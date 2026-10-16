//! Which addresses count as the public internet.

use std::net::IpAddr;

/// False for private, loopback, link-local, shared (CGNAT), benchmarking,
/// documentation and reserved ranges, IPv4-mapped forms included.
#[must_use]
pub fn is_public(ip: IpAddr) -> bool {
  match ip {
    IpAddr::V4(v4) => {
      let [a, b, ..] = v4.octets();
      !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_unspecified()
        || v4.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
    },
    IpAddr::V6(v6) => {
      if let Some(v4) = v6.to_ipv4_mapped() {
        return is_public(IpAddr::V4(v4));
      }
      let first = v6.segments()[0];
      !(v6.is_loopback() || v6.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80)
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn classifies_addresses() {
    for private in [
      "10.0.0.1",
      "127.0.0.1",
      "169.254.169.254",
      "192.168.1.1",
      "100.64.0.1",
      "::1",
      "fd00::1",
      "::ffff:10.0.0.1",
    ] {
      assert!(!is_public(private.parse().unwrap()), "{private}");
    }
    for public in ["1.1.1.1", "8.8.8.8", "2606:4700::1111"] {
      assert!(is_public(public.parse().unwrap()), "{public}");
    }
  }
}
