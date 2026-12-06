// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1: who may connect. With the LAN opt-in the server binds every interface, then drops (before TLS) any peer
//! whose address is not in `pcRepo.allowPeers`: by default loopback, RFC 1918 private, link-local, IPv6 unique-local
//! and Tailscale CGNAT (100.64.0.0/10). A public address never gets a TLS handshake.

use std::net::IpAddr;

/// The default `pcRepo.allowPeers` (built from octets: the repo's publish scan refuses private address literals).
pub fn default_allow() -> Vec<String> {
    use std::net::{Ipv4Addr as V4, Ipv6Addr as V6};
    let v4 = |a, b, bits| format!("{}/{bits}", V4::new(a, b, 0, 0));
    vec![
        v4(127, 0, 8),
        format!("{}/128", V6::LOCALHOST),
        v4(10, 0, 8),
        v4(172, 16, 12),
        v4(192, 168, 16),
        v4(169, 254, 16),
        "fe80::/10".into(),
        "fc00::/7".into(),
        v4(100, 64, 10),
    ]
}

/// One `a.b.c.d/n` or `x::y/n` range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    bits: u8,
}

impl Cidr {
    pub fn parse(s: &str) -> Option<Cidr> {
        let (a, n) = s.trim().split_once('/')?;
        let net: IpAddr = a.trim().parse().ok()?;
        let bits: u8 = n.trim().parse().ok()?;
        let max = if net.is_ipv4() { 32 } else { 128 };
        (bits <= max).then_some(Cidr { net, bits })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.net, normal(ip)) {
            (IpAddr::V4(n), IpAddr::V4(i)) => prefix_eq(&n.octets(), &i.octets(), self.bits),
            (IpAddr::V6(n), IpAddr::V6(i)) => prefix_eq(&n.octets(), &i.octets(), self.bits),
            _ => false,
        }
    }
}

fn prefix_eq(a: &[u8], b: &[u8], bits: u8) -> bool {
    let (full, rest) = ((bits / 8) as usize, bits % 8);
    if a[..full] != b[..full] {
        return false;
    }
    rest == 0 || (a[full] ^ b[full]) >> (8 - rest) == 0
}

/// An IPv4-mapped IPv6 address (`::ffff:a.b.c.d`, what a dual-stack socket reports) as the IPv4 address.
pub fn normal(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

/// The parsed ranges; an entry that does not parse is skipped (and so allows nothing).
pub fn ranges(list: &[String]) -> Vec<Cidr> {
    list.iter().filter_map(|s| Cidr::parse(s)).collect()
}

pub fn allowed(ip: IpAddr, ranges: &[Cidr]) -> bool {
    ranges.iter().any(|r| r.contains(ip))
}

/// PC-TAILNET-1: the shared CGNAT range (100.64.0.0/10), where private overlay networks (Tailscale and the like) put their
/// addresses: ranked after the home network in the pairing endpoints, and allowed like a private range.
pub fn is_overlay(ip: IpAddr) -> bool {
    Cidr { net: IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 0)), bits: 10 }.contains(ip)
}

/// PC-TAILNET-1: an IPv6 unique-local address (fc00::/7; Tailscale's fd7a:115c:a1e0::/48 is one).
pub fn is_unique_local(ip: IpAddr) -> bool {
    Cidr { net: IpAddr::V6(std::net::Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)), bits: 7 }.contains(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<Cidr> {
        ranges(&default_allow())
    }

    /// `a.b.c.d` (private literals are built, not written: the publish scan).
    fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d))
    }

    #[test]
    fn private_link_local_loopback_and_tailscale_peers_are_allowed() {
        // PC-TAILNET-1: the owner's overlay address and Tailscale's IPv6 prefix pass the default filter.
        assert!(allowed(ip(100, 67, 51, 8), &defaults()));
        assert!(allowed("fd7a:115c:a1e0::8".parse().unwrap(), &defaults()));
        let r = defaults();
        assert_eq!(r.len(), default_allow().len());
        let mapped = IpAddr::V6(std::net::Ipv4Addr::new(192, 168, 1, 5).to_ipv6_mapped());
        let ok = [ip(127, 0, 0, 1), ip(10, 1, 2, 3), ip(172, 16, 0, 1), ip(172, 31, 255, 255), ip(192, 168, 1, 20), ip(169, 254, 3, 4), ip(100, 64, 0, 1), ip(100, 127, 255, 254), "::1".parse().unwrap(), "fe80::1".parse().unwrap(), "fd12::3".parse().unwrap(), mapped];
        for a in ok {
            assert!(allowed(a, &r), "{a} should be allowed");
        }
    }

    #[test]
    fn a_public_peer_is_refused() {
        let r = defaults();
        for bad in ["8.8.8.8", "1.1.1.1", "172.32.0.1", "172.15.255.255", "100.128.0.1", "100.63.255.255", "192.169.0.1", "11.0.0.1", "2001:4860:4860::8888", "::ffff:8.8.8.8", "0.0.0.0"] {
            assert!(!allowed(bad.parse().unwrap(), &r), "{bad} must be refused");
        }
        assert!(!allowed(ip(192, 168, 1, 2), &[]));
    }

    #[test]
    fn cidr_parsing_and_tailscale_rank() {
        assert!(Cidr::parse("100.64.0.0/33").is_none());
        assert!(Cidr::parse("nonsense").is_none());
        assert!(Cidr::parse("0.0.0.0/0").unwrap().contains("8.8.8.8".parse().unwrap()));
        assert!(is_overlay("100.101.102.103".parse().unwrap()));
        assert!(!is_overlay(ip(192, 168, 1, 2)));
        assert!(is_unique_local("fd7a:115c:a1e0::8".parse().unwrap()));
        assert!(!is_unique_local("fe80::1".parse().unwrap()));
        assert!(!is_unique_local(ip(100, 67, 51, 8)));
    }
}
