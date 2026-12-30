import { createHash, timingSafeEqual } from 'node:crypto';

let vercelCachePromise = null;

async function getVercelRuntimeCache() {
  if (!process.env.VERCEL) return null;
  if (!vercelCachePromise) {
    vercelCachePromise = import('@vercel/functions')
      .then((mod) => (typeof mod.getCache === 'function' ? mod.getCache({ namespace: 'velox_sig_v1' }) : null))
      .catch((err) => {
        console.error('[velox-signaling] runtime cache init failed:', err?.message || err);
        return null;
      });
  }
  return vercelCachePromise;
}

// Local in-memory fallback (for `node --test` and warm-instance fast-path if cache unavailable).
const memStore = new Map();

function memGet(key) {
  const entry = memStore.get(key);
  if (!entry) return null;
  if (entry.expiresAt <= Date.now()) {
    memStore.delete(key);
    return null;
  }
  return entry.value;
}

function memSet(key, value, ttlSec) {
  if (memStore.size > 4000) {
    const now = Date.now();
    for (const [k, v] of memStore.entries()) {
      if (v.expiresAt <= now) memStore.delete(k);
    }
  }
  memStore.set(key, { value, expiresAt: Date.now() + ttlSec * 1000 });
}

function memDelete(key) {
  memStore.delete(key);
}

export function createStore(customBackend = null) {
  if (customBackend) return customBackend;
  return {
    async get(key) {
      const cache = await getVercelRuntimeCache();
      if (cache) {
        try {
          const val = await cache.get(key);
          return val !== undefined ? val : null;
        } catch (err) {
          console.error('[velox-signaling] cache.get error:', err?.message || err);
          return null;
        }
      }
      return memGet(key);
    },
    async set(key, value, ttlSec) {
      const cache = await getVercelRuntimeCache();
      if (cache) {
        try {
          await cache.set(key, value, { ttl: ttlSec });
        } catch (err) {
          console.error('[velox-signaling] cache.set error:', err?.message || err);
        }
        return;
      }
      memSet(key, value, ttlSec);
    },
    async del(key) {
      const cache = await getVercelRuntimeCache();
      if (cache) {
        try {
          await cache.delete(key);
        } catch (err) {
          console.error('[velox-signaling] cache.delete error:', err?.message || err);
        }
        return;
      }
      memDelete(key);
    },
  };
}

const MAX_BODY_BYTES = 16 * 1024;
const ONLINE_WINDOW_SEC = 75;
const PEER_TTL_SEC = 30 * 24 * 3600;
const PREFIX_TTL_SEC = 24 * 3600;
const INBOX_REQ_TTL_SEC = 24 * 3600;
const PUNCH_TTL_SEC = 60;
const CODE_TTL_SEC = 600;
const RELEASE_CACHE_TTL_SEC = 180;
const GITHUB_RELEASE_API = 'https://api.github.com/repos/cosminministeri/velox/releases/latest';
const GITHUB_DOWNLOAD_PREFIX = 'https://github.com/cosminministeri/velox/releases/download/';
const MAX_PREFIX_ENTRIES = 64;
const MAX_INBOX_ITEMS = 16;
const MAX_PUNCH_ITEMS = 8;

const RE_VELOX_ID = /^VLX-[0-9A-F]{4}-[0-9A-F]{4}$/;
const RE_USER_TAG = /^[A-Za-z0-9._-]{3,24}#[0-9]{5}$/;
const RE_CERT_SHA = /^[0-9a-f]{64}$/;
const RE_HEX_ID = /^[0-9a-fA-F]{12,64}$/;
const RE_TOKEN = /^[A-Za-z0-9_-]{32,128}$/;
const RE_B64 = /^[A-Za-z0-9+/=_-]{16,8192}$/;

function nowSec() {
  return Math.floor(Date.now() / 1000);
}

function sha256Hex(input) {
  return createHash('sha256').update(String(input)).digest('hex');
}

function safeEqualHex(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string' || a.length !== b.length) return false;
  try {
    return timingSafeEqual(Buffer.from(a, 'utf8'), Buffer.from(b, 'utf8'));
  } catch {
    return false;
  }
}

function sanitizeDisplayName(raw) {
  if (typeof raw !== 'string') return '';
  let out = '';
  for (const ch of raw) {
    const code = ch.codePointAt(0) ?? 0;
    if (
      code < 0x20 ||
      code === 0x7f ||
      (code >= 0x202a && code <= 0x202e) ||
      (code >= 0x2066 && code <= 0x2069) ||
      code === 0x200e ||
      code === 0x200f ||
      code === 0x061c
    ) {
      continue;
    }
    out += ch;
    if (out.length >= 48) break;
  }
  return out.trim();
}

function normalizeOs(raw) {
  const s = typeof raw === 'string' ? raw.trim().toLowerCase() : '';
  if (s === 'windows' || s === 'android' || s === 'linux' || s === 'macos' || s === 'ios') {
    return s;
  }
  return 'unknown';
}

function extractClientIp(request) {
  // Prefer Vercel Edge-overwritten client IP header (not spoofable by callers).
  const fwd =
    request.headers.get('x-vercel-forwarded-for') ||
    request.headers.get('x-real-ip') ||
    request.headers.get('x-forwarded-for') ||
    '';
  const first = fwd.split(',')[0]?.trim() || '';
  return first.slice(0, 64) || 'unknown';
}

function jsonResponse(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': 'no-store, max-age=0',
      'x-content-type-options': 'nosniff',
    },
  });
}

async function readJsonBody(request) {
  const contentLen = Number(request.headers.get('content-length') || '0');
  if (Number.isFinite(contentLen) && contentLen > MAX_BODY_BYTES) {
    return { error: 'payload_too_large', status: 413 };
  }
  const text = await request.text();
  if (Buffer.byteLength(text, 'utf8') > MAX_BODY_BYTES) {
    return { error: 'payload_too_large', status: 413 };
  }
  try {
    const data = JSON.parse(text);
    if (!data || typeof data !== 'object' || Array.isArray(data)) {
      return { error: 'invalid_json_object', status: 400 };
    }
    return { data };
  } catch {
    return { error: 'invalid_json', status: 400 };
  }
}

async function checkRateLimit(store, bucket, ip, limitPerMin) {
  const windowId = Math.floor(nowSec() / 60);
  const key = `rl:${bucket}:${sha256Hex(ip).slice(0, 16)}:${windowId}`;
  const current = Number((await store.get(key)) || 0);
  if (current >= limitPerMin) return false;
  await store.set(key, current + 1, 70);
  return true;
}

function isPeerInboxOnline(peer, now) {
  return Boolean(
    peer &&
    typeof peer.last_seen === 'number' &&
    Number.isFinite(peer.last_seen) &&
    peer.last_seen > 0 &&
    now - peer.last_seen <= ONLINE_WINDOW_SEC
  );
}

function isPeerOnline(peer, now) {
  return Boolean(peer && peer.accepting === true && isPeerInboxOnline(peer, now));
}

function publicPeerSummary(peer, now) {
  return {
    velox_id: peer.velox_id,
    user_tag: peer.user_tag,
    display_name: peer.display_name,
    os: peer.os,
    online: isPeerOnline(peer, now),
    inbox_online: isPeerInboxOnline(peer, now),
    cert_sha256: peer.cert_sha256,
    inbox_pubkey: peer.inbox_pubkey,
  };
}

async function verifyPeerAuth(store, veloxId, ownerToken) {
  if (!RE_VELOX_ID.test(veloxId || '') || !RE_TOKEN.test(ownerToken || '')) {
    return { error: 'invalid_auth', status: 401 };
  }
  const peer = await store.get(`peer:${veloxId}`);
  if (!peer) {
    return { error: 'peer_not_registered', status: 404 };
  }
  const hash = sha256Hex(ownerToken);
  if (!safeEqualHex(peer.owner_hash, hash)) {
    return { error: 'unauthorized', status: 403 };
  }
  return { peer };
}

async function removeFromPrefixIndex(store, oldPeer) {
  if (!oldPeer || typeof oldPeer.velox_id !== 'string') return;
  const prefixes = new Set();
  if (typeof oldPeer.user_tag === 'string') {
    const tagName = oldPeer.user_tag.split('#')[0].toLowerCase();
    if (tagName.length >= 3) prefixes.add(tagName.slice(0, 3));
  }
  if (typeof oldPeer.display_name === 'string') {
    const dispLower = oldPeer.display_name.toLowerCase().replace(/[^a-z0-9._-]/g, '');
    if (dispLower.length >= 3) prefixes.add(dispLower.slice(0, 3));
  }
  for (const pfx of prefixes) {
    const key = `pfx:${pfx}`;
    const existing = await store.get(key);
    if (!Array.isArray(existing)) continue;
    const remaining = existing.filter((item) => item && item.velox_id !== oldPeer.velox_id);
    if (remaining.length !== existing.length) {
      if (remaining.length === 0) await store.del(key);
      else await store.set(key, remaining, PREFIX_TTL_SEC);
    }
  }
}

async function updatePrefixIndex(store, peer, now) {
  const prefixes = new Set();
  const tagName = peer.user_tag.split('#')[0].toLowerCase();
  if (tagName.length >= 3) prefixes.add(tagName.slice(0, 3));
  const dispLower = peer.display_name.toLowerCase().replace(/[^a-z0-9._-]/g, '');
  if (dispLower.length >= 3) prefixes.add(dispLower.slice(0, 3));

  for (const pfx of prefixes) {
    const key = `pfx:${pfx}`;
    const existing = await store.get(key);
    const list = Array.isArray(existing) ? existing : [];
    const filtered = list.filter(
      (item) =>
        item &&
        typeof item.velox_id === 'string' &&
        item.velox_id !== peer.velox_id &&
        now - Number(item.updated_at || 0) < PREFIX_TTL_SEC
    );
    filtered.unshift({
      velox_id: peer.velox_id,
      user_tag: peer.user_tag,
      display_name: peer.display_name,
      os: peer.os,
      updated_at: now,
    });
    await store.set(key, filtered.slice(0, MAX_PREFIX_ENTRIES), PREFIX_TTL_SEC);
  }
}

function parseLatestReleasePayload(gh) {
  if (!gh || typeof gh !== 'object') return null;
  const rawTag = typeof gh.tag_name === 'string' ? gh.tag_name.trim() : '';
  const version = rawTag.replace(/^[vV]/, '');
  if (!/^[0-9]+\.[0-9]+\.[0-9]+$/.test(version)) return null;

  const assets = Array.isArray(gh.assets) ? gh.assets : [];
  const body = typeof gh.body === 'string' ? gh.body : '';

  const pickAsset = (exactName) => {
    const a = assets.find((item) => item && typeof item.name === 'string' && item.name.toLowerCase() === exactName.toLowerCase());
    if (!a) return null;
    const dlUrl = typeof a.browser_download_url === 'string' ? a.browser_download_url.trim() : '';
    if (!dlUrl.startsWith(GITHUB_DOWNLOAD_PREFIX)) return null;
    let sha = '';
    if (typeof a.digest === 'string' && a.digest.toLowerCase().startsWith('sha256:')) {
      sha = a.digest.slice(7).trim().toLowerCase();
    }
    if (!RE_CERT_SHA.test(sha)) {
      const escaped = exactName.replace(/\./g, '\\.');
      const m = body.match(new RegExp(`${escaped}[^\\n]*?([0-9a-fA-F]{64})`));
      if (m) sha = m[1].toLowerCase();
    }
    if (!RE_CERT_SHA.test(sha)) return null;
    const size = Number.isFinite(Number(a.size)) && Number(a.size) > 0 ? Math.floor(Number(a.size)) : 0;
    return { url: dlUrl, sha256: sha, size };
  };

  const win = pickAsset('Velox-Setup.exe');
  const apk = pickAsset('Velox-Android.apk');
  if (!win && !apk) return null;

  let androidVersionCode = 0;
  const vcMatch = body.match(/versionCode\s*=\s*([0-9]{1,6})/i);
  if (vcMatch) {
    androidVersionCode = Number(vcMatch[1]) || 0;
  }

  return {
    version,
    tag: rawTag,
    published_at: typeof gh.published_at === 'string' ? gh.published_at : '',
    windows_url: win ? win.url : '',
    windows_sha256: win ? win.sha256 : '',
    windows_size: win ? win.size : 0,
    windows_is_installer: Boolean(win),
    android_version: apk ? version : '',
    android_version_code: apk ? androidVersionCode : 0,
    android_url: apk ? apk.url : '',
    android_sha256: apk ? apk.sha256 : '',
    android_size: apk ? apk.size : 0,
  };
}

export async function handleSignalingRequest(request, customStore = null, customFetch = fetch) {
  const store = createStore(customStore);
  const url = new URL(request.url);
  const routeParam = (url.searchParams.get('__route') || '').replace(/^\/+|\/+$/g, '');
  const path = routeParam ? `/api/v1/${routeParam}` : url.pathname.replace(/\/+$/, '');
  const method = request.method.toUpperCase();
  const ip = extractClientIp(request);
  const now = nowSec();

  // 1. Health check
  if (method === 'GET' && (path === '/api/v1/health' || path === '/api/v1' || path === '/api/v1/index')) {
    return jsonResponse({
      ok: true,
      service: 'velox-signaling',
      version: 1,
      region: process.env.VERCEL_REGION || 'fra1',
      now,
    });
  }

  // 1b. Cached Global Latest Release Manifest (rate-limit-free in-app auto-updater for PC & Android)
  if (method === 'GET' && path === '/api/v1/latest-release') {
    if (!(await checkRateLimit(store, 'rel', ip, 60))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const cacheKey = 'meta:latest_release_v1';
    const forceRefresh = url.searchParams.get('fresh') === '1';
    const cached = await store.get(cacheKey);
    if (cached && typeof cached === 'object' && typeof cached.version === 'string') {
      const age = now - Number(cached.fetched_at || 0);
      // Enforce a 90s global upstream cooldown even on `?fresh=1` (<=40 req/hr < GitHub 60/hr unauth quota).
      if (!forceRefresh || age < 90) {
        return jsonResponse({ ok: true, cached: true, ...cached, now });
      }
    }
    try {
      const headers = {
        accept: 'application/vnd.github+json',
        'user-agent': 'Velox-Signaling-ReleaseProxy/1.0',
      };
      if (process.env.GITHUB_RELEASE_TOKEN) {
        headers.authorization = `Bearer ${process.env.GITHUB_RELEASE_TOKEN}`;
      }
      const ghRes = await customFetch(GITHUB_RELEASE_API, { headers });
      if (!ghRes.ok) {
        if (cached && typeof cached === 'object' && typeof cached.version === 'string') {
          return jsonResponse({ ok: true, cached: true, stale: true, ...cached, now });
        }
        return jsonResponse({ ok: false, error: `upstream_${ghRes.status}` }, 502);
      }
      const ghJson = await ghRes.json();
      const parsed = parseLatestReleasePayload(ghJson);
      if (!parsed) {
        return jsonResponse({ ok: false, error: 'invalid_release_payload' }, 502);
      }
      const record = { ...parsed, fetched_at: now };
      await store.set(cacheKey, record, RELEASE_CACHE_TTL_SEC);
      return jsonResponse({ ok: true, cached: false, ...record, now });
    } catch (err) {
      console.error('[velox-signaling] latest-release fetch failed:', err?.message || err);
      if (cached && typeof cached === 'object' && typeof cached.version === 'string') {
        return jsonResponse({ ok: true, cached: true, stale: true, ...cached, now });
      }
      return jsonResponse({ ok: false, error: 'upstream_unreachable' }, 502);
    }
  }

  // 2. Register / Heartbeat
  if (method === 'POST' && path === '/api/v1/register') {
    if (!(await checkRateLimit(store, 'reg', ip, 90))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const b = parsed.data;

    const veloxId = typeof b.velox_id === 'string' ? b.velox_id.trim().toUpperCase() : '';
    const userTag = typeof b.user_tag === 'string' ? b.user_tag.trim() : '';
    const displayName = sanitizeDisplayName(b.display_name) || userTag.split('#')[0] || 'Velox';
    const os = normalizeOs(b.os);
    const certSha = typeof b.cert_sha256 === 'string' ? b.cert_sha256.trim().toLowerCase() : '';
    const inboxPubkey = typeof b.inbox_pubkey === 'string' ? b.inbox_pubkey.trim() : '';
    const ownerToken = typeof b.owner_token === 'string' ? b.owner_token.trim() : '';
    const accepting = b.accepting !== false;

    if (
      !RE_VELOX_ID.test(veloxId) ||
      !RE_USER_TAG.test(userTag) ||
      !RE_CERT_SHA.test(certSha) ||
      !RE_B64.test(inboxPubkey) ||
      !RE_TOKEN.test(ownerToken)
    ) {
      return jsonResponse({ ok: false, error: 'invalid_fields' }, 400);
    }

    const ownerHash = sha256Hex(ownerToken);
    const existingPeer = await store.get(`peer:${veloxId}`);
    if (existingPeer && !safeEqualHex(existingPeer.owner_hash, ownerHash)) {
      return jsonResponse({ ok: false, error: 'velox_id_owned_by_other' }, 403);
    }

    const tagKey = `tag:${userTag.toLowerCase()}`;
    const existingTag = await store.get(tagKey);
    if (existingTag && existingTag.velox_id !== veloxId && !safeEqualHex(existingTag.owner_hash, ownerHash)) {
      return jsonResponse({ ok: false, error: 'tag_taken' }, 409);
    }

    // Release old tag and stale prefix index if user renamed their username/display name.
    if (existingPeer && typeof existingPeer.user_tag === 'string' && existingPeer.user_tag.toLowerCase() !== userTag.toLowerCase()) {
      const oldTagKey = `tag:${existingPeer.user_tag.toLowerCase()}`;
      const oldTag = await store.get(oldTagKey);
      if (oldTag && oldTag.velox_id === veloxId) {
        await store.del(oldTagKey);
      }
      await removeFromPrefixIndex(store, existingPeer);
    } else if (existingPeer && existingPeer.display_name !== displayName) {
      await removeFromPrefixIndex(store, existingPeer);
    }

    const peerRecord = {
      velox_id: veloxId,
      user_tag: userTag,
      display_name: displayName,
      os,
      cert_sha256: certSha,
      inbox_pubkey: inboxPubkey,
      owner_hash: ownerHash,
      accepting,
      last_seen: now,
    };

    await store.set(`peer:${veloxId}`, peerRecord, PEER_TTL_SEC);
    await store.set(tagKey, { velox_id: veloxId, owner_hash: ownerHash, user_tag: userTag }, PEER_TTL_SEC);
    await updatePrefixIndex(store, peerRecord, now);

    return jsonResponse({
      ok: true,
      velox_id: veloxId,
      user_tag: userTag,
      online: accepting,
      inbox_online: true,
      now,
    });
  }

  // 3. Unregister (clean shutdown / offline)
  if (method === 'POST' && path === '/api/v1/unregister') {
    if (!(await checkRateLimit(store, 'unreg', ip, 60))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const veloxId = typeof parsed.data.velox_id === 'string' ? parsed.data.velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof parsed.data.owner_token === 'string' ? parsed.data.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    await Promise.all([
      store.set(
        `peer:${veloxId}`,
        { ...auth.peer, accepting: false, last_seen: 0 },
        PEER_TTL_SEC
      ),
      store.del(`inbox_punch:${veloxId}`),
      store.del(`inbox_wol:${veloxId}`),
    ]);
    return jsonResponse({ ok: true, now });
  }

  // 4. Worldwide Search (exact Username#12345 or 3+ char name prefix — ZERO IPs exposed!)
  if (method === 'GET' && path === '/api/v1/search') {
    if (!(await checkRateLimit(store, 'search', ip, 45))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const q = (url.searchParams.get('q') || '').trim();
    if (q.length < 3 || q.length > 40) {
      return jsonResponse({ ok: true, results: [] });
    }

    if (RE_USER_TAG.test(q)) {
      const tagEntry = await store.get(`tag:${q.toLowerCase()}`);
      if (!tagEntry || !tagEntry.velox_id) {
        return jsonResponse({ ok: true, results: [] });
      }
      const peer = await store.get(`peer:${tagEntry.velox_id}`);
      if (!peer) {
        return jsonResponse({ ok: true, results: [] });
      }
      return jsonResponse({ ok: true, results: [publicPeerSummary(peer, now)] });
    }

    const qLower = q.toLowerCase();
    const pfxKey = `pfx:${qLower.replace(/[^a-z0-9._-]/g, '').slice(0, 3)}`;
    const bucket = await store.get(pfxKey);
    if (!Array.isArray(bucket) || bucket.length === 0) {
      return jsonResponse({ ok: true, results: [] });
    }

    const matchedIds = [];
    for (const item of bucket) {
      if (!item || typeof item.velox_id !== 'string') continue;
      const tagMatch = typeof item.user_tag === 'string' && item.user_tag.toLowerCase().includes(qLower);
      const nameMatch = typeof item.display_name === 'string' && item.display_name.toLowerCase().includes(qLower);
      if (tagMatch || nameMatch) {
        matchedIds.push(item.velox_id);
        if (matchedIds.length >= 8) break;
      }
    }

    const results = [];
    const seen = new Set();
    for (const vid of matchedIds) {
      if (seen.has(vid)) continue;
      seen.add(vid);
      const peer = await store.get(`peer:${vid}`);
      if (peer) results.push(publicPeerSummary(peer, now));
    }
    results.sort((a, b) => Number(b.online) - Number(a.online) || a.user_tag.localeCompare(b.user_tag));
    return jsonResponse({ ok: true, results });
  }

  // 5. Batch Friend Presence Status (authenticated)
  if (method === 'POST' && path === '/api/v1/presence') {
    if (!(await checkRateLimit(store, 'pres', ip, 90))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const veloxId = typeof parsed.data.velox_id === 'string' ? parsed.data.velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof parsed.data.owner_token === 'string' ? parsed.data.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const peerIds = Array.isArray(parsed.data.peer_ids) ? parsed.data.peer_ids.slice(0, 32) : [];
    const statuses = {};
    for (const rawId of peerIds) {
      const id = typeof rawId === 'string' ? rawId.trim().toUpperCase() : '';
      if (!RE_VELOX_ID.test(id)) continue;
      const p = await store.get(`peer:${id}`);
      if (p) {
        statuses[id] = publicPeerSummary(p, now);
      }
    }
    return jsonResponse({ ok: true, statuses, now });
  }

  // 6. Send Zero-Knowledge E2E-Encrypted Friend Request
  if (method === 'POST' && path === '/api/v1/friend-request') {
    if (!(await checkRateLimit(store, 'freq', ip, 20))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const b = parsed.data;

    const fromId = typeof b.from_velox_id === 'string' ? b.from_velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof b.owner_token === 'string' ? b.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, fromId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const requestId = typeof b.request_id === 'string' ? b.request_id.trim() : '';
    const targetTag = typeof b.target_tag === 'string' ? b.target_tag.trim() : '';
    const encryptedPayload = typeof b.encrypted_payload === 'string' ? b.encrypted_payload.trim() : '';
    if (!RE_HEX_ID.test(requestId) || !RE_USER_TAG.test(targetTag) || !RE_B64.test(encryptedPayload)) {
      return jsonResponse({ ok: false, error: 'invalid_fields' }, 400);
    }

    const tagEntry = await store.get(`tag:${targetTag.toLowerCase()}`);
    if (!tagEntry || !tagEntry.velox_id) {
      return jsonResponse({ ok: false, error: 'target_not_found' }, 404);
    }
    if (tagEntry.velox_id === fromId) {
      return jsonResponse({ ok: false, error: 'cannot_add_self' }, 400);
    }
    const targetPeer = await store.get(`peer:${tagEntry.velox_id}`);
    if (!targetPeer) {
      return jsonResponse({ ok: false, error: 'target_not_found' }, 404);
    }

    const inboxKey = `inbox_fr:${targetPeer.velox_id}`;
    const existing = await store.get(inboxKey);
    const list = Array.isArray(existing) ? existing : [];
    const cleaned = list.filter(
      (item) =>
        item &&
        item.from_velox_id !== fromId &&
        now - Number(item.created_at || 0) < INBOX_REQ_TTL_SEC
    );
    cleaned.unshift({
      request_id: requestId,
      from_velox_id: fromId,
      from_tag: auth.peer.user_tag,
      from_name: auth.peer.display_name,
      from_os: auth.peer.os,
      from_cert_sha256: auth.peer.cert_sha256,
      from_inbox_pubkey: auth.peer.inbox_pubkey,
      encrypted_payload: encryptedPayload,
      created_at: now,
    });
    await store.set(inboxKey, cleaned.slice(0, MAX_INBOX_ITEMS), INBOX_REQ_TTL_SEC);

    return jsonResponse({
      ok: true,
      request_id: requestId,
      target: publicPeerSummary(targetPeer, now),
    });
  }

  // 7. Respond to Friend Request (Accept / Reject)
  if (method === 'POST' && path === '/api/v1/friend-response') {
    if (!(await checkRateLimit(store, 'fresp', ip, 30))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const b = parsed.data;

    const veloxId = typeof b.velox_id === 'string' ? b.velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof b.owner_token === 'string' ? b.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const requestId = typeof b.request_id === 'string' ? b.request_id.trim() : '';
    const fromVeloxId = typeof b.from_velox_id === 'string' ? b.from_velox_id.trim().toUpperCase() : '';
    const accepted = b.accepted === true;
    const access = typeof b.access === 'string' ? b.access.trim() : 'ask_approval';
    const encryptedPayload = typeof b.encrypted_payload === 'string' ? b.encrypted_payload.trim() : '';

    if (!RE_HEX_ID.test(requestId) || !RE_VELOX_ID.test(fromVeloxId)) {
      return jsonResponse({ ok: false, error: 'invalid_fields' }, 400);
    }
    if (accepted && !RE_B64.test(encryptedPayload)) {
      return jsonResponse({ ok: false, error: 'missing_encrypted_payload' }, 400);
    }

    // Verify a matching pending friend request actually exists in receiver's inbox (anti-injection!).
    const inboxKey = `inbox_fr:${veloxId}`;
    const existing = await store.get(inboxKey);
    const matchedReq = Array.isArray(existing)
      ? existing.find(
          (item) =>
            item &&
            item.request_id === requestId &&
            item.from_velox_id === fromVeloxId &&
            now - Number(item.created_at || 0) < INBOX_REQ_TTL_SEC
        )
      : null;
    if (!matchedReq) {
      return jsonResponse({ ok: false, error: 'request_not_found' }, 404);
    }

    const remaining = existing.filter((item) => item && item.request_id !== requestId);
    if (remaining.length === 0) {
      await store.del(inboxKey);
    } else {
      await store.set(inboxKey, remaining, INBOX_REQ_TTL_SEC);
    }

    // Deliver response to original requester.
    const respKey = `inbox_resp:${fromVeloxId}`;
    const existingResp = await store.get(respKey);
    const respList = Array.isArray(existingResp) ? existingResp : [];
    const cleanedResp = respList.filter(
      (item) =>
        item &&
        item.request_id !== requestId &&
        now - Number(item.created_at || 0) < INBOX_REQ_TTL_SEC
    );
    cleanedResp.unshift({
      request_id: requestId,
      accepted,
      access,
      host_velox_id: veloxId,
      host_tag: auth.peer.user_tag,
      host_name: auth.peer.display_name,
      host_os: auth.peer.os,
      host_cert_sha256: auth.peer.cert_sha256,
      host_inbox_pubkey: auth.peer.inbox_pubkey,
      encrypted_payload: accepted ? encryptedPayload : '',
      created_at: now,
    });
    await store.set(respKey, cleanedResp.slice(0, MAX_INBOX_ITEMS), INBOX_REQ_TTL_SEC);

    return jsonResponse({ ok: true, request_id: requestId, accepted });
  }

  // 8. Poll Authenticated Host Inbox (Headers X-Velox-Id + X-Velox-Token)
  // NOTE: punch_acks live in per-punch keys `pack:<target>:<punchId>` fetched via GET /api/v1/punch-ack
  // so host inbox polling NEVER steals or deletes client punch_acks across processes!
  if (method === 'GET' && path === '/api/v1/inbox') {
    if (!(await checkRateLimit(store, 'inbox', ip, 120))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const veloxId = (request.headers.get('x-velox-id') || '').trim().toUpperCase();
    const ownerToken = (request.headers.get('x-velox-token') || '').trim();
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const [rawFr, rawResp, rawPunch, rawWol] = await Promise.all([
      store.get(`inbox_fr:${veloxId}`),
      store.get(`inbox_resp:${veloxId}`),
      store.get(`inbox_punch:${veloxId}`),
      store.get(`inbox_wol:${veloxId}`),
    ]);

    const friendRequests = Array.isArray(rawFr)
      ? rawFr.filter((i) => i && now - Number(i.created_at || 0) < INBOX_REQ_TTL_SEC)
      : [];
    const friendResponses = Array.isArray(rawResp)
      ? rawResp.filter((i) => i && now - Number(i.created_at || 0) < INBOX_REQ_TTL_SEC)
      : [];
    const punches = Array.isArray(rawPunch)
      ? rawPunch.filter((i) => i && now - Number(i.created_at || 0) < PUNCH_TTL_SEC)
      : [];
    const wolRequests = Array.isArray(rawWol)
      ? rawWol.filter((i) => i && now - Number(i.created_at || 0) < PUNCH_TTL_SEC)
      : [];

    if (punches.length > 0) await store.del(`inbox_punch:${veloxId}`);
    if (wolRequests.length > 0) await store.del(`inbox_wol:${veloxId}`);

    return jsonResponse({
      ok: true,
      friend_requests: friendRequests,
      friend_responses: friendResponses,
      punches,
      punch_acks: [],
      wol_requests: wolRequests,
      now,
    });
  }

  // 8b. Poll Dedicated Punch-Ack by punch_id (Headers X-Velox-Id + X-Velox-Token)
  if (method === 'GET' && path === '/api/v1/punch-ack') {
    if (!(await checkRateLimit(store, 'pack_get', ip, 180))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const veloxId = (request.headers.get('x-velox-id') || '').trim().toUpperCase();
    const ownerToken = (request.headers.get('x-velox-token') || '').trim();
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const punchId = (url.searchParams.get('punch_id') || '').trim();
    if (!RE_HEX_ID.test(punchId)) {
      return jsonResponse({ ok: false, error: 'invalid_punch_id' }, 400);
    }
    const key = `pack:${veloxId}:${punchId}`;
    const ack = await store.get(key);
    if (!ack || now - Number(ack.created_at || 0) >= PUNCH_TTL_SEC) {
      return jsonResponse({ ok: true, punch_ack: null, now });
    }
    await store.del(key);
    return jsonResponse({ ok: true, punch_ack: ack, now });
  }

  // 9. Ack consumed friend responses
  if (method === 'POST' && path === '/api/v1/inbox-ack') {
    if (!(await checkRateLimit(store, 'inack', ip, 60))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const veloxId = typeof parsed.data.velox_id === 'string' ? parsed.data.velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof parsed.data.owner_token === 'string' ? parsed.data.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const ids = new Set(
      Array.isArray(parsed.data.response_ids)
        ? parsed.data.response_ids.filter((x) => typeof x === 'string')
        : []
    );
    if (ids.size > 0) {
      const respKey = `inbox_resp:${veloxId}`;
      const existing = await store.get(respKey);
      if (Array.isArray(existing)) {
        const remaining = existing.filter((i) => i && !ids.has(i.request_id));
        if (remaining.length === 0) await store.del(respKey);
        else await store.set(respKey, remaining, INBOX_REQ_TTL_SEC);
      }
    }
    return jsonResponse({ ok: true });
  }

  // 10. Coordinated E2E-Encrypted UDP Hole-Punch Request & Ack
  if (method === 'POST' && (path === '/api/v1/punch' || path === '/api/v1/punch-ack')) {
    if (!(await checkRateLimit(store, 'punch', ip, 40))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const b = parsed.data;

    const fromId = typeof b.from_velox_id === 'string' ? b.from_velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof b.owner_token === 'string' ? b.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, fromId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const punchId = typeof b.punch_id === 'string' ? b.punch_id.trim() : '';
    const targetId = typeof b.target_velox_id === 'string' ? b.target_velox_id.trim().toUpperCase() : '';
    const encryptedPayload = typeof b.encrypted_payload === 'string' ? b.encrypted_payload.trim() : '';
    if (!RE_HEX_ID.test(punchId) || !RE_VELOX_ID.test(targetId) || !RE_B64.test(encryptedPayload)) {
      return jsonResponse({ ok: false, error: 'invalid_fields' }, 400);
    }

    const targetPeer = await store.get(`peer:${targetId}`);
    if (!targetPeer) {
      return jsonResponse({ ok: false, error: 'target_not_found' }, 404);
    }

    const isAck = path === '/api/v1/punch-ack';
    if (isAck) {
      // Dedicated per-(target, punch_id) key eliminates cross-process inbox theft & slot eviction DoS.
      await store.set(
        `pack:${targetId}:${punchId}`,
        {
          punch_id: punchId,
          from_velox_id: fromId,
          encrypted_payload: encryptedPayload,
          created_at: now,
        },
        PUNCH_TTL_SEC
      );
      return jsonResponse({ ok: true, punch_id: punchId });
    }

    const key = `inbox_punch:${targetId}`;
    const existing = await store.get(key);
    const list = Array.isArray(existing) ? existing : [];
    // Deduplicate by sender `from_velox_id` so one spammer cannot evict other peers' punch slots!
    const cleaned = list.filter(
      (i) =>
        i &&
        i.from_velox_id !== fromId &&
        i.punch_id !== punchId &&
        now - Number(i.created_at || 0) < PUNCH_TTL_SEC
    );
    cleaned.unshift({
      punch_id: punchId,
      from_velox_id: fromId,
      encrypted_payload: encryptedPayload,
      created_at: now,
    });
    await store.set(key, cleaned.slice(0, MAX_PUNCH_ITEMS), PUNCH_TTL_SEC);
    return jsonResponse({ ok: true, punch_id: punchId });
  }

  // 11. Zero-Knowledge Temporary Access Code (8-char PIN -> E2E-encrypted connect envelope)
  if (method === 'POST' && path === '/api/v1/connect-code') {
    if (!(await checkRateLimit(store, 'code_set', ip, 30))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const b = parsed.data;

    const veloxId = typeof b.velox_id === 'string' ? b.velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof b.owner_token === 'string' ? b.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, veloxId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const codeHash = typeof b.code_hash === 'string' ? b.code_hash.trim().toLowerCase() : '';
    const encryptedPayload = typeof b.encrypted_payload === 'string' ? b.encrypted_payload.trim() : '';
    if (!RE_CERT_SHA.test(codeHash) || !RE_B64.test(encryptedPayload)) {
      return jsonResponse({ ok: false, error: 'invalid_fields' }, 400);
    }

    await store.set(
      `code:${codeHash}`,
      {
        velox_id: veloxId,
        user_tag: auth.peer.user_tag,
        display_name: auth.peer.display_name,
        os: auth.peer.os,
        cert_sha256: auth.peer.cert_sha256,
        inbox_pubkey: auth.peer.inbox_pubkey,
        encrypted_payload: encryptedPayload,
        created_at: now,
      },
      CODE_TTL_SEC
    );
    return jsonResponse({ ok: true, ttl: CODE_TTL_SEC });
  }

  if (method === 'GET' && path === '/api/v1/connect-code') {
    if (!(await checkRateLimit(store, 'code_get', ip, 20))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const codeHash = (url.searchParams.get('hash') || '').trim().toLowerCase();
    if (!RE_CERT_SHA.test(codeHash)) {
      return jsonResponse({ ok: false, error: 'invalid_hash' }, 400);
    }
    const entry = await store.get(`code:${codeHash}`);
    if (!entry) {
      return jsonResponse({ ok: false, error: 'code_not_found' }, 404);
    }
    return jsonResponse({ ok: true, entry });
  }

  // 12. Zero-Knowledge E2E-Encrypted Remote Wake-on-LAN Bridge Request
  if (method === 'POST' && path === '/api/v1/wol-relay') {
    if (!(await checkRateLimit(store, 'wol', ip, 10))) {
      return jsonResponse({ ok: false, error: 'rate_limited' }, 429);
    }
    const parsed = await readJsonBody(request);
    if (parsed.error) return jsonResponse({ ok: false, error: parsed.error }, parsed.status);
    const b = parsed.data;

    const fromId = typeof b.from_velox_id === 'string' ? b.from_velox_id.trim().toUpperCase() : '';
    const ownerToken = typeof b.owner_token === 'string' ? b.owner_token.trim() : '';
    const auth = await verifyPeerAuth(store, fromId, ownerToken);
    if (auth.error) return jsonResponse({ ok: false, error: auth.error }, auth.status);

    const wolId = typeof b.wol_id === 'string' ? b.wol_id.trim() : '';
    const bridgeId = typeof b.bridge_velox_id === 'string' ? b.bridge_velox_id.trim().toUpperCase() : '';
    const encryptedPayload = typeof b.encrypted_payload === 'string' ? b.encrypted_payload.trim() : '';
    if (!RE_HEX_ID.test(wolId) || !RE_VELOX_ID.test(bridgeId) || !RE_B64.test(encryptedPayload)) {
      return jsonResponse({ ok: false, error: 'invalid_fields' }, 400);
    }
    if (bridgeId === fromId) {
      return jsonResponse({ ok: false, error: 'invalid_bridge' }, 400);
    }
    const bridgePeer = await store.get(`peer:${bridgeId}`);
    if (!bridgePeer || !isPeerInboxOnline(bridgePeer, now)) {
      return jsonResponse({ ok: false, error: 'bridge_not_found' }, 404);
    }

    const key = `inbox_wol:${bridgeId}`;
    const existing = await store.get(key);
    const list = Array.isArray(existing) ? existing : [];
    const cleaned = list.filter(
      (i) =>
        i &&
        i.from_velox_id !== fromId &&
        i.wol_id !== wolId &&
        now - Number(i.created_at || 0) < PUNCH_TTL_SEC
    );
    cleaned.unshift({
      wol_id: wolId,
      from_velox_id: fromId,
      encrypted_payload: encryptedPayload,
      created_at: now,
    });
    await store.set(key, cleaned.slice(0, MAX_PUNCH_ITEMS), PUNCH_TTL_SEC);
    return jsonResponse({ ok: true, wol_id: wolId });
  }

  return jsonResponse({ ok: false, error: 'not_found' }, 404);
}

export async function GET(request) {
  return handleSignalingRequest(request);
}

export async function POST(request) {
  return handleSignalingRequest(request);
}
