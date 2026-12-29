use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// Detect usable LAN IPv4 addresses on this machine.
/// Works on Windows, Linux, macOS, and Android.
pub fn detect_lan_ips() -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = Vec::new();

    // Primary trick: UDP connect to an external IP (no packet is sent) to discover default route IP.
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() && !v4.is_link_local() {
                        ips.push(v4);
                    }
                }
            }
        }
    }

    // Enumerate network interfaces via local-ip-address (may not work on all Android versions).
    if let Ok(ifaces) = local_ip_address::list_afinet_netifas() {
        for (_name, ip) in ifaces {
            if let IpAddr::V4(v4) = ip {
                if !v4.is_loopback()
                    && !v4.is_unspecified()
                    && !v4.is_link_local()
                    && !ips.contains(&v4)
                {
                    ips.push(v4);
                }
            }
        }
    }

    // Sort so private LAN addresses (192.168.x.x, 10.x.x.x, 172.16-31.x.x) come first.
    ips.sort_by_key(|ip| {
        let o = ip.octets();
        if o[0] == 192 && o[1] == 168 {
            0
        } else if o[0] == 10 {
            1
        } else if o[0] == 172 && (16..=31).contains(&o[1]) {
            2
        } else {
            3
        }
    });

    if ips.is_empty() {
        ips.push(Ipv4Addr::LOCALHOST);
    }

    ips
}

pub fn primary_lan_ip() -> Ipv4Addr {
    detect_lan_ips()
        .into_iter()
        .next()
        .unwrap_or(Ipv4Addr::LOCALHOST)
}
