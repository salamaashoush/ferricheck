//! Which addresses count as the public internet.

use std::net::{IpAddr, Ipv4Addr};

/// False for private, loopback, link-local, shared (CGNAT), benchmarking,
/// documentation, multicast and reserved ranges. An IPv6 address that
/// carries an IPv4 one (mapped, NAT64, 6to4) is judged by the IPv4 address,
/// since that is where a translator or relay delivers it.
#[must_use]
pub fn is_public(ip: IpAddr) -> bool {
  match ip {
    IpAddr::V4(v4) => {
      let [a, b, c, _] = v4.octets();
      !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_unspecified()
        || v4.is_documentation()
        || v4.is_multicast()
        || a == 0
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
    },
    IpAddr::V6(v6) => {
      if let Some(v4) = v6.to_ipv4_mapped() {
        return is_public(IpAddr::V4(v4));
      }
      let o = v6.octets();
      let v4 = |a: u8, b: u8, c: u8, d: u8| is_public(IpAddr::V4(Ipv4Addr::new(a, b, c, d)));
      match v6.segments() {
        // Deprecated IPv4-compatible IPv6 (`::/96`, RFC 4291) and RFC 2765 SIIT
        // (`::ffff:0:0/96`) are non-globally-routable translation ranges.
        [0, 0, 0, 0, 0 | 0xffff, 0, ..] => return false,
        [0x64, 0xff9b, 0, 0, 0, 0, ..] => return v4(o[12], o[13], o[14], o[15]),
        // The local-use NAT64 prefix may be any length from /48 to /96, so
        // the IPv4 address may sit in any of the places RFC 6052 allows for
        // those; every one must be public.
        [0x64, 0xff9b, 1, ..] => {
          return v4(o[6], o[7], o[9], o[10])
            && v4(o[7], o[9], o[10], o[11])
            && v4(o[9], o[10], o[11], o[12])
            && v4(o[12], o[13], o[14], o[15]);
        },
        [0x2002, ..] => return v4(o[2], o[3], o[4], o[5]),
        _ => {},
      }
      let first = v6.segments()[0];
      !(v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || (first & 0xffc0) == 0xfec0)
    },
  }
}

/// A DNS server written as an IP address with an optional port: `1.1.1.1`,
/// `1.1.1.1:5353`, `2606:4700::1111` or `[2606:4700::1111]:53`.
#[must_use]
pub fn nameserver(text: &str) -> Option<std::net::SocketAddr> {
  let text = text.trim();
  if let Ok(address) = text.parse::<std::net::SocketAddr>() {
    return Some(address);
  }
  text
    .trim_matches(['[', ']'])
    .parse::<IpAddr>()
    .ok()
    .map(|ip| std::net::SocketAddr::new(ip, 53))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_nameservers() {
    assert_eq!(nameserver("1.1.1.1").unwrap().to_string(), "1.1.1.1:53");
    assert_eq!(nameserver("1.1.1.1:5353").unwrap().port(), 5353);
    assert_eq!(nameserver("[2606:4700::1111]:53").unwrap().port(), 53);
    assert_eq!(nameserver("2606:4700::1111").unwrap().port(), 53);
    assert!(nameserver("dns.example.com").is_none());
  }

  #[test]
  fn classifies_addresses() {
    for private in [
      "10.0.0.1",
      "127.0.0.1",
      "169.254.169.254",
      "192.168.1.1",
      "100.64.0.1",
      "100.127.255.254",
      "192.0.0.8",
      "198.18.0.1",
      "198.19.255.255",
      "240.0.0.1",
      "255.255.255.255",
      "224.0.0.1",
      "239.255.255.250",
      "0.1.2.3",
      "::1",
      "::",
      "fd00::1",
      "fe80::1",
      "fec0::1",
      "ff02::1",
      "::ffff:10.0.0.1",
      "::169.254.169.254",
      "::127.0.0.1",
      "::8.8.8.8",
      "::ffff:0:169.254.169.254",
      "::ffff:0:8.8.8.8",
      "64:ff9b::a9fe:a9fe",
      "64:ff9b::7f00:1",
      "64:ff9b:1::a00:1",
      "64:ff9b:1:a9fe:a9:fe00::",
      "2002:a9fe:a9fe::",
      "2002:7f00:1::1",
    ] {
      assert!(!is_public(private.parse().unwrap()), "{private}");
    }
    for public in [
      "1.1.1.1",
      "8.8.8.8",
      "100.128.0.1",
      "192.0.1.1",
      "2606:4700::1111",
      "64:ff9b::808:808",
      "64:ff9b:1:101:1:101:101:101",
      "2002:808:808::1",
    ] {
      assert!(is_public(public.parse().unwrap()), "{public}");
    }
  }
}
