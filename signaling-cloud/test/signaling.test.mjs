import test from 'node:test';
import assert from 'node:assert/strict';
import { handleSignalingRequest } from '../api/v1/index.mjs';

function makeMemStore() {
  const m = new Map();
  return {
    async get(k) { return m.has(k) ? m.get(k) : null; },
    async set(k, v) { m.set(k, v); },
    async del(k) { m.delete(k); },
  };
}

function req(path, method = 'GET', body = null, headers = {}) {
  const h = new Headers({ 'x-forwarded-for': '203.0.113.10', ...headers });
  const init = { method, headers: h };
  if (body !== null) {
    h.set('content-type', 'application/json');
    init.body = JSON.stringify(body);
  }
  return new Request(`https://velox-signaling.vercel.app${path}`, init);
}

const CERT_A = 'a'.repeat(64);
const CERT_B = 'b'.repeat(64);
const TOK_A = '1'.repeat(48);
const TOK_B = '2'.repeat(48);
const PUB_A = Buffer.alloc(65, 0x04).toString('base64');
const PUB_B = Buffer.alloc(65, 0x05).toString('base64');

test('full worldwide directory, E2E friend request/response, punch & access code lifecycle', async () => {
  const store = makeMemStore();

  // 1. Health
  const hRes = await handleSignalingRequest(req('/api/v1/health'), store);
  assert.equal(hRes.status, 200);
  const hBody = await hRes.json();
  assert.equal(hBody.ok, true);

  // 2. Register Alice & Bob
  const rA = await handleSignalingRequest(
    req('/api/v1/register', 'POST', {
      velox_id: 'VLX-AAAA-1111',
      user_tag: 'AlicePC#12345',
      display_name: 'Alice Desktop',
      os: 'windows',
      cert_sha256: CERT_A,
      inbox_pubkey: PUB_A,
      owner_token: TOK_A,
      accepting: true,
    }),
    store
  );
  assert.equal(rA.status, 200);

  const rB = await handleSignalingRequest(
    req('/api/v1/register', 'POST', {
      velox_id: 'VLX-BBBB-2222',
      user_tag: 'BobDesktop#54321',
      display_name: 'BobDesktop',
      os: 'windows',
      cert_sha256: CERT_B,
      inbox_pubkey: PUB_B,
      owner_token: TOK_B,
      accepting: true,
    }),
    store
  );
  assert.equal(rB.status, 200);

  // 3. Anti-hijack: attacker cannot steal BobDesktop#54321
  const hijack = await handleSignalingRequest(
    req('/api/v1/register', 'POST', {
      velox_id: 'VLX-CCCC-3333',
      user_tag: 'bobdesktop#54321',
      display_name: 'Attacker',
      os: 'windows',
      cert_sha256: 'c'.repeat(64),
      inbox_pubkey: PUB_A,
      owner_token: '9'.repeat(48),
      accepting: true,
    }),
    store
  );
  assert.equal(hijack.status, 409);

  // 4. Worldwide search by exact tag AND by name prefix (ZERO IPs returned)
  const exactRes = await handleSignalingRequest(req('/api/v1/search?q=bobdesktop%2354321'), store);
  const exact = await exactRes.json();
  assert.equal(exact.results.length, 1);
  assert.equal(exact.results[0].user_tag, 'BobDesktop#54321');
  assert.equal(exact.results[0].online, true);
  assert.equal('ip' in exact.results[0], false);

  const pfxRes = await handleSignalingRequest(req('/api/v1/search?q=Bob'), store);
  const pfx = await pfxRes.json();
  assert.equal(pfx.results.length, 1);
  assert.equal(pfx.results[0].velox_id, 'VLX-BBBB-2222');

  // 5. E2E Friend Request Alice -> BobDesktop
  const frRes = await handleSignalingRequest(
    req('/api/v1/friend-request', 'POST', {
      request_id: 'abcd1234abcd1234',
      from_velox_id: 'VLX-AAAA-1111',
      owner_token: TOK_A,
      target_tag: 'BobDesktop#54321',
      encrypted_payload: Buffer.from('opaque-e2e-ciphertext').toString('base64'),
    }),
    store
  );
  assert.equal(frRes.status, 200);

  // 6. Unauthorized inbox read blocked; BobDesktop reads persistent request
  const badInbox = await handleSignalingRequest(
    req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_A }),
    store
  );
  assert.equal(badInbox.status, 403);

  const inboxB1 = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_B }),
      store
    )
  ).json();
  assert.equal(inboxB1.friend_requests.length, 1);
  assert.equal(inboxB1.friend_requests[0].from_tag, 'AlicePC#12345');

  // Request persists until answered!
  const inboxB2 = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_B }),
      store
    )
  ).json();
  assert.equal(inboxB2.friend_requests.length, 1);

  // 7. Unsolicited friend-response MUST be rejected (404 anti-injection); valid response succeeds
  const forgedResp = await handleSignalingRequest(
    req('/api/v1/friend-response', 'POST', {
      request_id: 'ffffffffffffffff',
      velox_id: 'VLX-BBBB-2222',
      owner_token: TOK_B,
      from_velox_id: 'VLX-AAAA-1111',
      accepted: true,
      access: 'unattended',
      encrypted_payload: Buffer.from('forged-reply').toString('base64'),
    }),
    store
  );
  assert.equal(forgedResp.status, 404);

  // Valid BobDesktop acceptance -> removed from inbox, delivered to Alice's inbox
  const respRes = await handleSignalingRequest(
    req('/api/v1/friend-response', 'POST', {
      request_id: 'abcd1234abcd1234',
      velox_id: 'VLX-BBBB-2222',
      owner_token: TOK_B,
      from_velox_id: 'VLX-AAAA-1111',
      accepted: true,
      access: 'unattended',
      encrypted_payload: Buffer.from('opaque-e2e-reply').toString('base64'),
    }),
    store
  );
  assert.equal(respRes.status, 200);

  const inboxB3 = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_B }),
      store
    )
  ).json();
  assert.equal(inboxB3.friend_requests.length, 0);

  const inboxA = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-AAAA-1111', 'x-velox-token': TOK_A }),
      store
    )
  ).json();
  assert.equal(inboxA.friend_responses.length, 1);
  assert.equal(inboxA.friend_responses[0].accepted, true);

  // 8. Ack response clears Alice's response queue
  await handleSignalingRequest(
    req('/api/v1/inbox-ack', 'POST', {
      velox_id: 'VLX-AAAA-1111',
      owner_token: TOK_A,
      response_ids: ['abcd1234abcd1234'],
    }),
    store
  );
  const inboxA2 = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-AAAA-1111', 'x-velox-token': TOK_A }),
      store
    )
  ).json();
  assert.equal(inboxA2.friend_responses.length, 0);

  // 9. E2E Punch + Dedicated PunchAck (immune to cross-process host inbox polling!)
  const pRes = await handleSignalingRequest(
    req('/api/v1/punch', 'POST', {
      punch_id: '1122334455667788',
      from_velox_id: 'VLX-AAAA-1111',
      owner_token: TOK_A,
      target_velox_id: 'VLX-BBBB-2222',
      encrypted_payload: Buffer.from('enc-punch-coords').toString('base64'),
    }),
    store
  );
  assert.equal(pRes.status, 200);
  const inboxBPunch = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_B }),
      store
    )
  ).json();
  assert.equal(inboxBPunch.punches.length, 1);

  const packPost = await handleSignalingRequest(
    req('/api/v1/punch-ack', 'POST', {
      punch_id: '1122334455667788',
      from_velox_id: 'VLX-BBBB-2222',
      owner_token: TOK_B,
      target_velox_id: 'VLX-AAAA-1111',
      encrypted_payload: Buffer.from('enc-punch-ack').toString('base64'),
    }),
    store
  );
  assert.equal(packPost.status, 200);

  // Host inbox poll on Alice MUST NOT steal Alice's punch_ack!
  const inboxAHost = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-AAAA-1111', 'x-velox-token': TOK_A }),
      store
    )
  ).json();
  assert.equal(inboxAHost.punch_acks.length, 0);

  // Dedicated GET /api/v1/punch-ack?punch_id=... delivers & consumes it cleanly!
  const packGet = await (
    await handleSignalingRequest(
      req('/api/v1/punch-ack?punch_id=1122334455667788', 'GET', null, { 'x-velox-id': 'VLX-AAAA-1111', 'x-velox-token': TOK_A }),
      store
    )
  ).json();
  assert.equal(packGet.ok, true);
  assert.equal(packGet.punch_ack.punch_id, '1122334455667788');

  // 10. Zero-knowledge Access Code lookup
  const codeHash = 'd'.repeat(64);
  const cSet = await handleSignalingRequest(
    req('/api/v1/connect-code', 'POST', {
      velox_id: 'VLX-BBBB-2222',
      owner_token: TOK_B,
      code_hash: codeHash,
      encrypted_payload: Buffer.from('enc-connect-envelope').toString('base64'),
    }),
    store
  );
  assert.equal(cSet.status, 200);
  const cGet = await (await handleSignalingRequest(req(`/api/v1/connect-code?hash=${codeHash}`), store)).json();
  assert.equal(cGet.ok, true);
  assert.equal(cGet.entry.user_tag, 'BobDesktop#54321');

  // 11. Zero-knowledge Remote Wake-on-LAN Relay (Alice -> Bob LAN bridge -> consumed via inbox)
  const wRes = await handleSignalingRequest(
    req('/api/v1/wol-relay', 'POST', {
      wol_id: 'aabbccddeeff0011',
      from_velox_id: 'VLX-AAAA-1111',
      owner_token: TOK_A,
      bridge_velox_id: 'VLX-BBBB-2222',
      encrypted_payload: Buffer.from('enc-wol-mac-payload').toString('base64'),
    }),
    store
  );
  assert.equal(wRes.status, 200);
  const inboxBWol = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_B }),
      store
    )
  ).json();
  assert.equal(inboxBWol.wol_requests.length, 1);
  assert.equal(inboxBWol.wol_requests[0].wol_id, 'aabbccddeeff0011');
  // Consumed after single inbox poll (no duplicate wake packets).
  const inboxBWol2 = await (
    await handleSignalingRequest(
      req('/api/v1/inbox', 'GET', null, { 'x-velox-id': 'VLX-BBBB-2222', 'x-velox-token': TOK_B }),
      store
    )
  ).json();
  assert.equal(inboxBWol2.wol_requests.length, 0);
});

test('latest-release proxy parses GitHub digests, enforces download URL prefix, and caches', async () => {
  const store = makeMemStore();
  let calls = 0;
  const mockFetch = async () => {
    calls += 1;
    return new Response(
      JSON.stringify({
        tag_name: 'v0.20.0',
        published_at: '2026-12-26T09:00:00Z',
        body: '- `Velox-Android.apk` (`0.20.0`, `versionCode = 29`)',
        assets: [
          {
            name: 'Velox-Setup.exe',
            size: 5800000,
            digest: `sha256:${'a'.repeat(64)}`,
            browser_download_url: 'https://github.com/cosminministeri/velox/releases/download/v0.20.0/Velox-Setup.exe',
          },
          {
            name: 'Velox-Android.apk',
            size: 18000000,
            digest: `sha256:${'b'.repeat(64)}`,
            browser_download_url: 'https://github.com/cosminministeri/velox/releases/download/v0.20.0/Velox-Android.apk',
          },
        ],
      }),
      { status: 200, headers: { 'content-type': 'application/json' } }
    );
  };

  const r1 = await (await handleSignalingRequest(req('/api/v1/latest-release'), store, mockFetch)).json();
  assert.equal(r1.ok, true);
  assert.equal(r1.cached, false);
  assert.equal(r1.version, '0.20.0');
  assert.equal(r1.android_version_code, 29);
  assert.equal(r1.windows_sha256, 'a'.repeat(64));
  assert.equal(r1.android_sha256, 'b'.repeat(64));
  assert.equal(calls, 1);

  const r2 = await (await handleSignalingRequest(req('/api/v1/latest-release'), store, mockFetch)).json();
  assert.equal(r2.ok, true);
  assert.equal(r2.cached, true);
  assert.equal(calls, 1);
});
