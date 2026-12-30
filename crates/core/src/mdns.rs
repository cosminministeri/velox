//! Pure-Rust mDNS (`_velox._udp.local.`) RFC 6762 / RFC 6763 wire codec with
//! bounded DNS decompression (compression-loop DoS defense) and strict sanitization.

use std::collections::HashMap;
use std::net::Ipv4Addr;

use crate::friends::{format_user_tag, parse_user_tag};
use crate::settings::{is_forbidden_display_char, sanitize_device_name};

/// Standard mDNS IPv4 multicast group (`224.0.0.251`).
pub const MDNS_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);

/// Standard mDNS UDP port (`5353`).
pub const MDNS_PORT: u16 = 5353;

/// DNS-SD service type advertised by Velox hosts on the local network.
pub const VELOX_MDNS_SERVICE: &str = "_velox._udp.local.";

const MDNS_TTL_SECS: u32 = 120;
const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_PTR: u16 = 12;
const DNS_TYPE_TXT: u16 = 16;
const DNS_TYPE_SRV: u16 = 33;
const DNS_TYPE_ANY: u16 = 255;
const DNS_CLASS_IN: u16 = 1;
const DNS_CLASS_CACHE_FLUSH: u16 = 0x8000;
const DNS_CLASS_MASK: u16 = 0x7FFF;

const MAX_DNS_PACKET_BYTES: usize = 4096;
const MAX_DNS_RECORDS: usize = 64;
const MAX_DNS_NAME_BYTES: usize = 255;
const MAX_POINTER_JUMPS: usize = 16;
const MAX_LABEL_BYTES: usize = 63;
const MAX_OS_CHARS: usize = 32;
const MAX_VELOX_ID_BYTES: usize = 64;

/// Discovered or advertised Velox mDNS peer record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsPeerRecord {
    pub name: String,
    pub ipv4: String,
    pub port: u16,
    pub velox_id: Option<String>,
    pub user_tag: Option<String>,
    pub os: String,
    pub mac_address: Option<String>,
}

/// Decoded Velox mDNS packet (either a service discovery query or a peer announcement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdnsPacket {
    Query,
    Announcement(MdnsPeerRecord),
}

/// Builds a standard RFC 6762 mDNS PTR query packet for `_velox._udp.local.`.
pub fn build_mdns_query_packet() -> Vec<u8> {
    let mut pkt = Vec::with_capacity(48);
    // Header: ID=0, Flags=0x0000 (standard query), QD=1, AN=0, NS=0, AR=0.
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0x0000u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());

    // Question: _velox._udp.local. IN PTR
    encode_dns_name(&mut pkt, &["_velox", "_udp", "local"]);
    pkt.extend_from_slice(&DNS_TYPE_PTR.to_be_bytes());
    pkt.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    pkt
}

/// Builds an RFC 6762 / RFC 6763 mDNS authoritative response (`flags = 0x8400`, TTL 120s)
/// carrying PTR, SRV, TXT (`name`, `id`, `tag`, `os`, optional `mac`), and A records for a Velox host.
pub fn build_mdns_response_packet(record: &MdnsPeerRecord) -> Vec<u8> {
    let clean_name = {
        let s = sanitize_device_name(&record.name);
        if s.is_empty() {
            "Velox PC".to_owned()
        } else {
            s
        }
    };
    let clean_os = sanitize_os_label(&record.os);
    let clean_vid = sanitize_velox_id(record.velox_id.as_deref());
    let clean_tag = record
        .user_tag
        .as_deref()
        .and_then(|raw| parse_user_tag(raw).map(|(u, c)| format_user_tag(&u, &c)));
    let clean_mac = record
        .mac_address
        .as_deref()
        .and_then(crate::wol::normalize_mac_address);
    let parsed_ipv4 = record
        .ipv4
        .trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|ip| is_usable_peer_ipv4(*ip));

    let instance_label = sanitize_instance_label(&clean_name);
    let host_label = sanitize_host_label(&instance_label);
    let ancount: u16 = if parsed_ipv4.is_some() { 4 } else { 3 };

    let mut pkt = Vec::with_capacity(256);
    // Header: ID=0, Flags=0x8400 (Response + Authoritative), QD=0, AN=3..4, NS=0, AR=0.
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0x8400u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&ancount.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());

    // 1. PTR: _velox._udp.local. -> <instance>._velox._udp.local. (shared record: no cache-flush bit).
    let mut ptr_rdata = Vec::with_capacity(96);
    encode_dns_name(&mut ptr_rdata, &[&instance_label, "_velox", "_udp", "local"]);
    write_rr(
        &mut pkt,
        &["_velox", "_udp", "local"],
        DNS_TYPE_PTR,
        DNS_CLASS_IN,
        MDNS_TTL_SECS,
        &ptr_rdata,
    );

    // 2. SRV: <instance>._velox._udp.local. -> <host>.local.:<port>
    let mut srv_rdata = Vec::with_capacity(80);
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
    srv_rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
    srv_rdata.extend_from_slice(&record.port.to_be_bytes());
    encode_dns_name(&mut srv_rdata, &[&host_label, "local"]);
    write_rr(
        &mut pkt,
        &[&instance_label, "_velox", "_udp", "local"],
        DNS_TYPE_SRV,
        DNS_CLASS_IN | DNS_CLASS_CACHE_FLUSH,
        MDNS_TTL_SECS,
        &srv_rdata,
    );

    // 3. TXT: name=..., id=..., tag=..., os=..., mac=...
    let mut txt_rdata = Vec::with_capacity(144);
    push_txt_entry(&mut txt_rdata, &format!("name={clean_name}"));
    if let Some(ref vid) = clean_vid {
        push_txt_entry(&mut txt_rdata, &format!("id={vid}"));
    }
    if let Some(ref tag) = clean_tag {
        push_txt_entry(&mut txt_rdata, &format!("tag={tag}"));
    }
    push_txt_entry(&mut txt_rdata, &format!("os={clean_os}"));
    if let Some(ref mac) = clean_mac {
        push_txt_entry(&mut txt_rdata, &format!("mac={mac}"));
    }
    write_rr(
        &mut pkt,
        &[&instance_label, "_velox", "_udp", "local"],
        DNS_TYPE_TXT,
        DNS_CLASS_IN | DNS_CLASS_CACHE_FLUSH,
        MDNS_TTL_SECS,
        &txt_rdata,
    );

    // 4. A: <host>.local. -> <ipv4>
    if let Some(ip) = parsed_ipv4 {
        write_rr(
            &mut pkt,
            &[&host_label, "local"],
            DNS_TYPE_A,
            DNS_CLASS_IN | DNS_CLASS_CACHE_FLUSH,
            MDNS_TTL_SECS,
            &ip.octets(),
        );
    }

    pkt
}

/// Safely decodes a Velox mDNS wire packet (Query or Announcement).
///
/// Enforces strict bounds checking, a maximum of 16 DNS compression-pointer jumps to defeat
/// compression-loop DoS attacks, and Unicode Bidi/control character sanitization.
pub fn parse_mdns_packet(buf: &[u8]) -> Option<MdnsPacket> {
    if buf.len() < 12 || buf.len() > MAX_DNS_PACKET_BYTES {
        return None;
    }

    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    let is_response = (flags & 0x8000) != 0;
    let rcode = flags & 0x000F;
    if rcode != 0 {
        return None;
    }

    let qdcount = usize::from(u16::from_be_bytes([buf[4], buf[5]]));
    let ancount = usize::from(u16::from_be_bytes([buf[6], buf[7]]));
    let nscount = usize::from(u16::from_be_bytes([buf[8], buf[9]]));
    let arcount = usize::from(u16::from_be_bytes([buf[10], buf[11]]));
    let total_entries = qdcount
        .checked_add(ancount)?
        .checked_add(nscount)?
        .checked_add(arcount)?;
    if total_entries > MAX_DNS_RECORDS {
        return None;
    }

    let mut pos = 12usize;

    if !is_response {
        for _ in 0..qdcount {
            let qname = read_dns_name(buf, &mut pos)?;
            if pos.checked_add(4)? > buf.len() {
                return None;
            }
            let qtype = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
            let qclass = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) & DNS_CLASS_MASK;
            pos += 4;

            if qname.eq_ignore_ascii_case(VELOX_MDNS_SERVICE)
                && (qtype == DNS_TYPE_PTR || qtype == DNS_TYPE_ANY)
                && (qclass == DNS_CLASS_IN || qclass == DNS_TYPE_ANY)
            {
                return Some(MdnsPacket::Query);
            }
        }
        return None;
    }

    // Response packet: skip any echoed question entries safely.
    for _ in 0..qdcount {
        let _ = read_dns_name(buf, &mut pos)?;
        pos = pos.checked_add(4)?;
        if pos > buf.len() {
            return None;
        }
    }

    let total_rrs = ancount.checked_add(nscount)?.checked_add(arcount)?;
    let mut ptr_instance: Option<String> = None;
    let mut srv_records: HashMap<String, (u16, String)> = HashMap::new();
    let mut txt_records: HashMap<String, TxtFields> = HashMap::new();
    let mut a_records: HashMap<String, Ipv4Addr> = HashMap::new();

    for _ in 0..total_rrs {
        let rname = read_dns_name(buf, &mut pos)?;
        if pos.checked_add(10)? > buf.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
        let rclass = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) & DNS_CLASS_MASK;
        let ttl = u32::from_be_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]);
        let rdlen = usize::from(u16::from_be_bytes([buf[pos + 8], buf[pos + 9]]));
        pos += 10;

        let rdata_start = pos;
        let rdata_end = pos.checked_add(rdlen)?;
        if rdata_end > buf.len() {
            return None;
        }
        pos = rdata_end;

        // Ignore non-IN classes and mDNS goodbye packets (TTL == 0).
        if rclass != DNS_CLASS_IN || ttl == 0 {
            continue;
        }

        let rname_lower = rname.to_ascii_lowercase();
        match rtype {
            DNS_TYPE_PTR if rname_lower == VELOX_MDNS_SERVICE => {
                let mut p = rdata_start;
                let target = read_dns_name(buf, &mut p)?;
                if p != rdata_end {
                    return None;
                }
                if ptr_instance.is_none() {
                    ptr_instance = Some(target);
                }
            }
            DNS_TYPE_SRV => {
                if rdlen < 6 {
                    return None;
                }
                let port = u16::from_be_bytes([buf[rdata_start + 4], buf[rdata_start + 5]]);
                let mut p = rdata_start + 6;
                let target = read_dns_name(buf, &mut p)?;
                if p != rdata_end {
                    return None;
                }
                if port > 0 {
                    srv_records.insert(rname_lower, (port, target.to_ascii_lowercase()));
                }
            }
            DNS_TYPE_TXT => {
                let fields = parse_txt_rdata(&buf[rdata_start..rdata_end])?;
                txt_records.insert(rname_lower, fields);
            }
            DNS_TYPE_A => {
                if rdlen != 4 {
                    return None;
                }
                let ip = Ipv4Addr::new(
                    buf[rdata_start],
                    buf[rdata_start + 1],
                    buf[rdata_start + 2],
                    buf[rdata_start + 3],
                );
                if is_usable_peer_ipv4(ip) {
                    a_records.insert(rname_lower, ip);
                }
            }
            _ => {}
        }
    }

    let suffix = format!(".{VELOX_MDNS_SERVICE}");
    let instance_name = ptr_instance.or_else(|| {
        srv_records
            .keys()
            .find(|k| k.ends_with(&suffix))
            .cloned()
    })?;
    let instance_lower = instance_name.to_ascii_lowercase();
    if !instance_lower.ends_with(&suffix) {
        return None;
    }

    let (port, target_host) = srv_records.get(&instance_lower)?;
    let ipv4 = a_records.get(target_host)?;
    let txt = txt_records.get(&instance_lower);

    let fallback_instance_label = instance_name
        .split('.')
        .next()
        .unwrap_or_default();
    let name = txt
        .and_then(|t| t.name.as_deref())
        .map(sanitize_device_name)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let cleaned = sanitize_device_name(fallback_instance_label);
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        })?;

    let os = txt
        .and_then(|t| t.os.as_deref())
        .map(sanitize_os_label)
        .unwrap_or_else(|| "unknown".to_owned());
    let velox_id = txt.and_then(|t| sanitize_velox_id(t.velox_id.as_deref()));
    let user_tag = txt.and_then(|t| {
        t.user_tag
            .as_deref()
            .and_then(|raw| parse_user_tag(raw).map(|(u, c)| format_user_tag(&u, &c)))
    });
    let mac_address = txt.and_then(|t| {
        t.mac_address
            .as_deref()
            .and_then(crate::wol::normalize_mac_address)
    });

    Some(MdnsPacket::Announcement(MdnsPeerRecord {
        name,
        ipv4: ipv4.to_string(),
        port: *port,
        velox_id,
        user_tag,
        os,
        mac_address,
    }))
}

#[derive(Default)]
struct TxtFields {
    name: Option<String>,
    velox_id: Option<String>,
    user_tag: Option<String>,
    os: Option<String>,
    mac_address: Option<String>,
}

fn parse_txt_rdata(rdata: &[u8]) -> Option<TxtFields> {
    let mut fields = TxtFields::default();
    let mut pos = 0usize;
    while pos < rdata.len() {
        let slen = usize::from(rdata[pos]);
        pos += 1;
        let end = pos.checked_add(slen)?;
        if end > rdata.len() {
            return None;
        }
        if let Ok(entry) = std::str::from_utf8(&rdata[pos..end]) {
            if let Some((k, v)) = entry.split_once('=') {
                if k.eq_ignore_ascii_case("name") {
                    fields.name = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("id") {
                    fields.velox_id = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("tag") {
                    fields.user_tag = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("os") {
                    fields.os = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("mac") {
                    fields.mac_address = Some(v.to_owned());
                }
            }
        }
        pos = end;
    }
    Some(fields)
}

fn write_rr(
    out: &mut Vec<u8>,
    labels: &[&str],
    rtype: u16,
    rclass: u16,
    ttl: u32,
    rdata: &[u8],
) {
    encode_dns_name(out, labels);
    out.extend_from_slice(&rtype.to_be_bytes());
    out.extend_from_slice(&rclass.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(rdata);
}

fn encode_dns_name(out: &mut Vec<u8>, labels: &[&str]) {
    for &label in labels {
        let bytes = label.as_bytes();
        let len = bytes.len().min(MAX_LABEL_BYTES);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}

fn push_txt_entry(out: &mut Vec<u8>, entry: &str) {
    let mut end = entry.len().min(255);
    while end > 0 && !entry.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        return;
    }
    out.push(end as u8);
    out.extend_from_slice(&entry.as_bytes()[..end]);
}

/// Safely reads a compressed or uncompressed DNS domain name from `buf` starting at `*offset`.
fn read_dns_name(buf: &[u8], offset: &mut usize) -> Option<String> {
    let mut pos = *offset;
    let mut jumped = false;
    let mut jumps = 0usize;
    let mut total_len = 0usize;
    let mut labels: Vec<String> = Vec::new();

    loop {
        let len_byte = *buf.get(pos)?;
        if len_byte == 0 {
            if !jumped {
                *offset = pos + 1;
            }
            break;
        }
        if (len_byte & 0xC0) == 0xC0 {
            jumps += 1;
            if jumps > MAX_POINTER_JUMPS {
                return None;
            }
            let next_byte = *buf.get(pos + 1)?;
            let ptr = (usize::from(len_byte & 0x3F) << 8) | usize::from(next_byte);
            if ptr >= buf.len() {
                return None;
            }
            if !jumped {
                *offset = pos + 2;
                jumped = true;
            }
            pos = ptr;
            continue;
        }
        if (len_byte & 0xC0) != 0 {
            return None;
        }
        let label_len = usize::from(len_byte);
        let start = pos + 1;
        let end = start.checked_add(label_len)?;
        let slice = buf.get(start..end)?;
        total_len = total_len.checked_add(label_len + 1)?;
        if total_len > MAX_DNS_NAME_BYTES {
            return None;
        }
        let label_str = std::str::from_utf8(slice).ok()?;
        labels.push(label_str.to_owned());
        pos = end;
    }

    if labels.is_empty() {
        Some(".".to_owned())
    } else {
        let mut joined = labels.join(".");
        joined.push('.');
        Some(joined)
    }
}

fn is_usable_peer_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private() || ip.is_loopback() || (a == 100 && (b & 0xC0) == 64)
}

fn sanitize_os_label(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !is_forbidden_display_char(*c) && !c.is_whitespace())
        .take(MAX_OS_CHARS)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_velox_id(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_VELOX_ID_BYTES
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn sanitize_instance_label(clean_name: &str) -> String {
    let mut out = String::new();
    for ch in clean_name.chars() {
        let mapped = if ch == '.' { '-' } else { ch };
        if out.len() + mapped.len_utf8() > MAX_LABEL_BYTES {
            break;
        }
        out.push(mapped);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "VeloxPC".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_host_label(instance: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in instance.chars() {
        if ch.is_ascii_alphanumeric() {
            if out.len() >= MAX_LABEL_BYTES {
                break;
            }
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !out.is_empty() && !last_dash && out.len() < MAX_LABEL_BYTES {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "velox-host".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_query_packet_roundtrip() {
        let pkt = build_mdns_query_packet();
        assert_eq!(parse_mdns_packet(&pkt), Some(MdnsPacket::Query));
    }

    #[test]
    fn mdns_announcement_roundtrip_with_readable_names_and_spaces() {
        for sample_name in ["PC-Fisso-Casa", "PC Fisso Casa Studio", "Workstation 4K"] {
            let record = MdnsPeerRecord {
                name: sample_name.to_owned(),
                ipv4: "192.168.1.44".to_owned(),
                port: 47984,
                velox_id: Some("VLX-7F3A-9C1B".to_owned()),
                user_tag: Some("Alice#12345".to_owned()),
                os: "windows".to_owned(),
                mac_address: Some("D8:BB:C1:12:34:56".to_owned()),
            };
            let pkt = build_mdns_response_packet(&record);
            assert_eq!(u16::from_be_bytes([pkt[2], pkt[3]]), 0x8400);
            let parsed = parse_mdns_packet(&pkt).expect("announcement must parse");
            assert_eq!(parsed, MdnsPacket::Announcement(record));
        }

        // Backward compatibility when mac_address is omitted, and normalization of lowercase/dash MAC.
        let no_mac = MdnsPeerRecord {
            name: "LegacyPC".to_owned(),
            ipv4: "192.168.1.55".to_owned(),
            port: 47984,
            velox_id: None,
            user_tag: None,
            os: "windows".to_owned(),
            mac_address: None,
        };
        let pkt_no_mac = build_mdns_response_packet(&no_mac);
        assert_eq!(
            parse_mdns_packet(&pkt_no_mac),
            Some(MdnsPacket::Announcement(no_mac))
        );

        let lower_mac = MdnsPeerRecord {
            name: "DashMacPC".to_owned(),
            ipv4: "192.168.1.56".to_owned(),
            port: 47984,
            velox_id: None,
            user_tag: None,
            os: "windows".to_owned(),
            mac_address: Some("aa-bb-cc-dd-ee-ff".to_owned()),
        };
        let pkt_lower = build_mdns_response_packet(&lower_mac);
        assert!(matches!(
            parse_mdns_packet(&pkt_lower),
            Some(MdnsPacket::Announcement(rec)) if rec.mac_address.as_deref() == Some("AA:BB:CC:DD:EE:FF")
        ));

        // Invalid/broadcast MAC is omitted cleanly without breaking announcement parsing.
        let bad_mac = MdnsPeerRecord {
            name: "BadMacPC".to_owned(),
            ipv4: "192.168.1.57".to_owned(),
            port: 47984,
            velox_id: None,
            user_tag: None,
            os: "windows".to_owned(),
            mac_address: Some("FF:FF:FF:FF:FF:FF".to_owned()),
        };
        let pkt_bad = build_mdns_response_packet(&bad_mac);
        assert!(matches!(
            parse_mdns_packet(&pkt_bad),
            Some(MdnsPacket::Announcement(rec)) if rec.mac_address.is_none()
        ));
    }

    #[test]
    fn mdns_sanitizes_bidi_and_control_chars_in_decoded_txt() {
        // Craft a response containing Bidi/control chars directly in TXT payload.
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&[0, 0, 0x84, 0x00, 0, 0, 0, 4, 0, 0, 0, 0]);
        let mut ptr_rdata = Vec::new();
        encode_dns_name(&mut ptr_rdata, &["EvilHost", "_velox", "_udp", "local"]);
        write_rr(
            &mut pkt,
            &["_velox", "_udp", "local"],
            DNS_TYPE_PTR,
            DNS_CLASS_IN,
            120,
            &ptr_rdata,
        );
        let mut srv_rdata = Vec::new();
        srv_rdata.extend_from_slice(&[0, 0, 0, 0]);
        srv_rdata.extend_from_slice(&47984u16.to_be_bytes());
        encode_dns_name(&mut srv_rdata, &["evilhost", "local"]);
        write_rr(
            &mut pkt,
            &["EvilHost", "_velox", "_udp", "local"],
            DNS_TYPE_SRV,
            DNS_CLASS_IN,
            120,
            &srv_rdata,
        );
        let mut txt_rdata = Vec::new();
        push_txt_entry(&mut txt_rdata, "name=PC\u{202E}Spoof\x07  Casa");
        push_txt_entry(&mut txt_rdata, "os=win\u{202E}dows\x00");
        write_rr(
            &mut pkt,
            &["EvilHost", "_velox", "_udp", "local"],
            DNS_TYPE_TXT,
            DNS_CLASS_IN,
            120,
            &txt_rdata,
        );
        write_rr(
            &mut pkt,
            &["evilhost", "local"],
            DNS_TYPE_A,
            DNS_CLASS_IN,
            120,
            &[192, 168, 1, 99],
        );

        let Some(MdnsPacket::Announcement(rec)) = parse_mdns_packet(&pkt) else {
            panic!("expected sanitized announcement");
        };
        assert_eq!(rec.name, "PCSpoof Casa");
        assert_eq!(rec.os, "windows");
        assert_eq!(rec.ipv4, "192.168.1.99");
        assert_eq!(rec.port, 47984);
    }

    #[test]
    fn mdns_defends_against_truncated_packets_and_compression_pointer_loops() {
        // Truncated packets of every prefix of a valid packet must return None (never panic).
        let valid = build_mdns_response_packet(&MdnsPeerRecord {
            name: "PC-Fisso-Casa".to_owned(),
            ipv4: "192.168.1.3".to_owned(),
            port: 47984,
            velox_id: Some("VLX-1234-ABCD".to_owned()),
            user_tag: None,
            os: "windows".to_owned(),
            mac_address: None,
        });
        for len in 0..valid.len() {
            assert!(
                parse_mdns_packet(&valid[..len]).is_none(),
                "truncated packet of len {len} must not decode"
            );
        }

        // Self-referential DNS compression pointer loop at offset 12 -> 0xC0 0x0C.
        let self_loop = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC0, 0x0C, 0x00, 0x0C, 0x00, 0x01,
        ];
        assert!(parse_mdns_packet(&self_loop).is_none());

        // Mutual two-hop compression pointer loop (12 -> 14 -> 12).
        let mutual_loop = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC0, 0x0E, 0xC0, 0x0C, 0x00, 0x0C, 0x00, 0x01,
        ];
        assert!(parse_mdns_packet(&mutual_loop).is_none());

        // Valid compression pointer chain (2 jumps) decodes properly.
        let mut compressed_query = Vec::new();
        compressed_query.extend_from_slice(&[0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0]);
        // Q1 at offset 12: _other._udp.local. (offset 19 is `_udp.local.`)
        encode_dns_name(&mut compressed_query, &["_other", "_udp", "local"]);
        compressed_query.extend_from_slice(&[0, 12, 0, 1]);
        // Q2: `\x06_velox` + pointer to offset 19 (`_udp.local.`)
        compressed_query.push(6);
        compressed_query.extend_from_slice(b"_velox");
        compressed_query.extend_from_slice(&[0xC0, 19]);
        compressed_query.extend_from_slice(&[0, 12, 0, 1]);
        assert_eq!(parse_mdns_packet(&compressed_query), Some(MdnsPacket::Query));
    }

    #[test]
    fn mdns_rejects_public_wan_and_non_local_ipv4_announcements() {
        let craft_response_with_ip = |octets: [u8; 4]| -> Vec<u8> {
            let mut pkt = Vec::new();
            pkt.extend_from_slice(&[0, 0, 0x84, 0x00, 0, 0, 0, 4, 0, 0, 0, 0]);
            let mut ptr_rdata = Vec::new();
            encode_dns_name(&mut ptr_rdata, &["RemotePC", "_velox", "_udp", "local"]);
            write_rr(
                &mut pkt,
                &["_velox", "_udp", "local"],
                DNS_TYPE_PTR,
                DNS_CLASS_IN,
                120,
                &ptr_rdata,
            );
            let mut srv_rdata = Vec::new();
            srv_rdata.extend_from_slice(&[0, 0, 0, 0]);
            srv_rdata.extend_from_slice(&47984u16.to_be_bytes());
            encode_dns_name(&mut srv_rdata, &["remotepc", "local"]);
            write_rr(
                &mut pkt,
                &["RemotePC", "_velox", "_udp", "local"],
                DNS_TYPE_SRV,
                DNS_CLASS_IN,
                120,
                &srv_rdata,
            );
            let mut txt_rdata = Vec::new();
            push_txt_entry(&mut txt_rdata, "name=RemotePC");
            push_txt_entry(&mut txt_rdata, "os=windows");
            write_rr(
                &mut pkt,
                &["RemotePC", "_velox", "_udp", "local"],
                DNS_TYPE_TXT,
                DNS_CLASS_IN,
                120,
                &txt_rdata,
            );
            write_rr(
                &mut pkt,
                &["remotepc", "local"],
                DNS_TYPE_A,
                DNS_CLASS_IN,
                120,
                &octets,
            );
            pkt
        };

        // Public WAN, link-local, unspecified, multicast, broadcast MUST be rejected.
        for rejected in [
            [203, 0, 113, 50],
            [8, 8, 8, 8],
            [169, 254, 1, 10],
            [100, 63, 255, 255],
            [100, 128, 0, 1],
            [0, 0, 0, 0],
            [224, 0, 0, 251],
            [255, 255, 255, 255],
        ] {
            let pkt = craft_response_with_ip(rejected);
            assert!(
                parse_mdns_packet(&pkt).is_none(),
                "mDNS announcement with disallowed IP {:?} must be discarded",
                Ipv4Addr::from(rejected)
            );
        }

        // Private LAN, Tailscale CGNAT, and loopback remain accepted at codec level.
        for allowed in [
            [192, 168, 1, 44],
            [10, 0, 0, 5],
            [172, 16, 0, 12],
            [100, 64, 0, 10],
            [127, 0, 0, 1],
        ] {
            let pkt = craft_response_with_ip(allowed);
            let expected = Ipv4Addr::from(allowed).to_string();
            assert!(matches!(
                parse_mdns_packet(&pkt),
                Some(MdnsPacket::Announcement(rec)) if rec.ipv4 == expected
            ));
        }
    }
}
