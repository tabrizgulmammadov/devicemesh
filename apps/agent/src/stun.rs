//! Minimal STUN binding request (RFC 5389) for the `public_ip` operation.
//! The answer comes from a third-party server, so it is parsed as untrusted data.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::Duration;

const COOKIE: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const MAPPED_ADDRESS: u16 = 0x0001;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Wait for one server's answer.
pub const TIMEOUT: Duration = Duration::from_secs(3);

pub fn request(txid: &[u8; 12]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    out[4..8].copy_from_slice(&COOKIE.to_be_bytes());
    out[8..].copy_from_slice(txid);
    out
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

/// The mapped address of a binding success response for `txid`. `None` for anything else.
pub fn parse_response(msg: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    if u16_at(msg, 0)? != BINDING_SUCCESS
        || msg.get(4..8)? != COOKIE.to_be_bytes()
        || msg.get(8..20)? != txid
    {
        return None;
    }
    let end = 20 + usize::from(u16_at(msg, 2)?);
    let body = msg.get(20..end)?;
    let mut plain = None;
    let mut i = 0;
    while i + 4 <= body.len() {
        let kind = u16_at(body, i)?;
        let len = usize::from(u16_at(body, i + 2)?);
        let value = body.get(i + 4..i + 4 + len)?;
        match kind {
            XOR_MAPPED_ADDRESS => return address(value, Some(txid)),
            MAPPED_ADDRESS => plain = address(value, None),
            _ => {}
        }
        i += 4 + len.div_ceil(4) * 4;
    }
    plain
}

/// MAPPED-ADDRESS value, or XOR-MAPPED-ADDRESS if `xor` holds the transaction ID.
fn address(v: &[u8], xor: Option<&[u8; 12]>) -> Option<SocketAddr> {
    let mut key = [0u8; 16];
    if let Some(txid) = xor {
        key[..4].copy_from_slice(&COOKIE.to_be_bytes());
        key[4..].copy_from_slice(txid);
    }
    let port = u16_at(v, 2)? ^ u16::from_be_bytes([key[0], key[1]]);
    let ip = match v.get(1)? {
        1 => {
            let b: [u8; 4] = v.get(4..8)?.try_into().ok()?;
            IpAddr::V4(Ipv4Addr::from(std::array::from_fn::<u8, 4, _>(|i| {
                b[i] ^ key[i]
            })))
        }
        2 => {
            let b: [u8; 16] = v.get(4..20)?.try_into().ok()?;
            IpAddr::V6(Ipv6Addr::from(std::array::from_fn::<u8, 16, _>(|i| {
                b[i] ^ key[i]
            })))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// Ask one server (`host:port`) for this host's public address. Blocking, one try.
pub fn query(server: &str, timeout: Duration) -> Result<SocketAddr, String> {
    let target = server
        .to_socket_addrs()
        .map_err(|e| format!("{server}: {e}"))?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| format!("{server}: no IPv4 address"))?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| e.to_string())?;
    let txid = devicemesh_protocol::random_bytes::<12>().map_err(|e| e.to_string())?;
    socket
        .send_to(&request(&txid), target)
        .map_err(|e| format!("{server}: {e}"))?;
    let mut buf = [0u8; 548];
    // One deadline for all reads, so a stream of foreign packets cannot hold the command open.
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("{server}: no answer"))?;
        socket
            .set_read_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        let (n, from) = socket
            .recv_from(&mut buf)
            .map_err(|e| format!("{server}: {e}"))?;
        if from == target
            && let Some(addr) = parse_response(&buf[..n], &txid)
        {
            return Ok(addr);
        }
    }
}

/// The public IPv4 from the first server that answers with one, and that server. Else each error.
/// The bot dials this address, so a private or loopback answer is not used.
pub fn public_ipv4(servers: &[String], timeout: Duration) -> Result<(Ipv4Addr, &str), Vec<String>> {
    let mut errors = Vec::new();
    for server in servers {
        match query(server, timeout) {
            Ok(SocketAddr::V4(a))
                if !(a.ip().is_private()
                    || a.ip().is_loopback()
                    || a.ip().is_link_local()
                    || a.ip().is_unspecified()
                    || a.ip().is_broadcast()
                    || a.ip().is_multicast()) =>
            {
                return Ok((*a.ip(), server));
            }
            Ok(a) => errors.push(format!("{server}: not a public IPv4: {}", a.ip())),
            Err(e) => errors.push(e),
        }
    }
    Err(errors)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const TXID: [u8; 12] = [
        0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
    ];

    fn response(attrs: &[u8]) -> Vec<u8> {
        let mut m = vec![0x01, 0x01];
        m.extend_from_slice(&u16::try_from(attrs.len()).unwrap_or(0).to_be_bytes());
        m.extend_from_slice(&COOKIE.to_be_bytes());
        m.extend_from_slice(&TXID);
        m.extend_from_slice(attrs);
        m
    }

    #[test]
    fn xor_mapped_ipv4_from_rfc5769_values() {
        // RFC 5769 section 2.2: SOFTWARE "test vector", then XOR-MAPPED-ADDRESS 192.0.2.1:32853.
        let attrs = [
            0x80, 0x22, 0x00, 0x0b, b't', b'e', b's', b't', b' ', b'v', b'e', b'c', b't', b'o',
            b'r', b' ', 0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43,
        ];
        assert_eq!(
            parse_response(&response(&attrs), &TXID),
            Some(
                "192.0.2.1:32853"
                    .parse()
                    .unwrap_or(SocketAddr::from(([0; 4], 0)))
            )
        );
    }

    #[test]
    fn xor_mapped_ipv6_round_trip() {
        let want: SocketAddr = "[2001:db8:1234:5678:11:2233:4455:6677]:32853"
            .parse()
            .unwrap_or(SocketAddr::from(([0; 4], 0)));
        let IpAddr::V6(ip) = want.ip() else { return };
        let mut key = COOKIE.to_be_bytes().to_vec();
        key.extend_from_slice(&TXID);
        let mut attrs = vec![0x00, 0x20, 0x00, 0x14, 0x00, 0x02];
        attrs.extend_from_slice(&(32853u16 ^ 0x2112).to_be_bytes());
        attrs.extend(ip.octets().iter().zip(&key).map(|(a, k)| a ^ k));
        assert_eq!(parse_response(&response(&attrs), &TXID), Some(want));
    }

    #[test]
    fn plain_mapped_address_is_a_fallback() {
        let attrs = [
            0x00, 0x01, 0x00, 0x08, 0x00, 0x01, 0x1f, 0x90, 203, 0, 113, 7,
        ];
        assert_eq!(
            parse_response(&response(&attrs), &TXID),
            Some(SocketAddr::from(([203, 0, 113, 7], 8080)))
        );
    }

    #[test]
    fn bad_responses_are_rejected_without_panic() {
        let good = response(&[
            0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43,
        ]);
        assert!(
            parse_response(&good, &[0; 12]).is_none(),
            "other transaction"
        );
        for cut in 0..good.len() {
            assert!(
                parse_response(&good[..cut], &TXID).is_none(),
                "cut at {cut}"
            );
        }
        let mut long = good.clone();
        long[2..4].copy_from_slice(&0xffffu16.to_be_bytes());
        assert!(
            parse_response(&long, &TXID).is_none(),
            "length past the end"
        );
        let mut family = good;
        family[21 + 4] = 9;
        assert!(parse_response(&family, &TXID).is_none(), "unknown family");
        assert_eq!(request(&TXID)[..8], [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
    }

    #[test]
    fn steady_junk_from_the_server_does_not_extend_the_timeout() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let (_, client) = server.recv_from(&mut buf).unwrap();
            for _ in 0..100 {
                let _ = server.send_to(b"junk", client);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let start = std::time::Instant::now();
        let r = query(&addr.to_string(), Duration::from_millis(300));
        assert!(r.is_err(), "{r:?}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }
}
