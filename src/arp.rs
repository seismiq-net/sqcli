//! The MAC addresses of hosts on the local network, read from the system's ARP
//! table.
//!
//! Probing a host makes the system resolve its MAC address, so once `detect`
//! has heard from a sensor the address is already in the table: no packets of
//! our own and no elevated rights are needed to read it.

use std::collections::HashMap;
use std::fmt::{self, Display};
use std::net::Ipv4Addr;
use std::str::FromStr;

use log::warn;

/// A hardware address.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) struct MacAddress([u8; 6]);

impl MacAddress {
    /// An entry still waiting for an answer is listed with an all-zero address.
    fn is_unresolved(&self) -> bool {
        self.0 == [0; 6]
    }
}

impl FromStr for MacAddress {
    type Err = ();

    /// Read `02:42:0d:98:86:a7` (Linux), `2:42:d:98:86:a7` (macOS drops
    /// leading zeros) or `02-42-0d-98-86-a7` (Windows).
    fn from_str(text: &str) -> Result<Self, ()> {
        let mut octets = [0u8; 6];
        let mut groups = text.split([':', '-']);
        for octet in octets.iter_mut() {
            let group = groups.next().ok_or(())?;
            if group.is_empty() || group.len() > 2 {
                return Err(());
            }
            *octet = u8::from_str_radix(group, 16).map_err(|_| ())?;
        }
        if groups.next().is_some() {
            return Err(());
        }
        Ok(MacAddress(octets))
    }
}

impl Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            a, b, c, d, e, g
        )
    }
}

/// The MAC address of every host in the system's ARP table, by IPv4 address.
///
/// A table that cannot be read gives an empty map, so the caller shows the
/// addresses as unknown rather than failing the whole scan.
pub(crate) fn mac_addresses() -> HashMap<Ipv4Addr, MacAddress> {
    match read_table() {
        Ok(text) => parse_table(&text),
        Err(e) => {
            warn!("could not read the ARP table: {}", e);
            HashMap::new()
        }
    }
}

#[cfg(target_os = "linux")]
fn read_table() -> std::io::Result<String> {
    std::fs::read_to_string("/proc/net/arp")
}

#[cfg(not(target_os = "linux"))]
fn read_table() -> std::io::Result<String> {
    // Windows' arp reads `-n` as something else; macOS and the BSDs need it to
    // skip a reverse DNS lookup per entry.
    let args: &[&str] = if cfg!(windows) { &["-a"] } else { &["-an"] };
    let output = std::process::Command::new("arp").args(args).output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "arp exited with {}",
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Pull the address pairs out of an ARP table listing.
///
/// The three systems lay their tables out differently, but each entry is one
/// line holding the IPv4 address before the MAC address, so one reading covers
/// them all. Lines without both, such as headers, are skipped.
fn parse_table(text: &str) -> HashMap<Ipv4Addr, MacAddress> {
    let mut table = HashMap::new();
    for line in text.lines() {
        let mut address = None;
        let mut mac = None;
        for token in line.split_whitespace() {
            // macOS writes the address in parentheses.
            let token = token.trim_matches(|c| c == '(' || c == ')');
            if address.is_none() {
                address = token.parse::<Ipv4Addr>().ok();
            } else if mac.is_none() {
                mac = token.parse::<MacAddress>().ok();
            }
        }
        if let (Some(address), Some(mac)) = (address, mac) {
            if !mac.is_unresolved() {
                table.insert(address, mac);
            }
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor() -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 178, 113)
    }

    fn sensor_mac() -> MacAddress {
        MacAddress([0x02, 0x42, 0x0d, 0x98, 0x86, 0xa7])
    }

    #[test]
    fn reads_linux_proc_net_arp() {
        let text = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.178.113  0x1         0x2         02:42:0d:98:86:a7     *        eno1
192.168.178.1    0x1         0x2         3c:a6:2f:11:22:33     *        eno1
";
        let table = parse_table(text);
        assert_eq!(table.len(), 2);
        assert_eq!(table[&sensor()], sensor_mac());
    }

    #[test]
    fn reads_macos_arp_output() {
        let text = "\
? (192.168.178.1) at 3c:a6:2f:11:22:33 on en0 ifscope [ethernet]
? (192.168.178.113) at 2:42:d:98:86:a7 on en0 ifscope [ethernet]
? (192.168.178.200) at (incomplete) on en0 ifscope [ethernet]
";
        let table = parse_table(text);
        assert_eq!(table.len(), 2);
        assert_eq!(table[&sensor()], sensor_mac());
    }

    #[test]
    fn reads_windows_arp_output() {
        let text = "\
Interface: 192.168.178.10 --- 0xb
  Internet Address      Physical Address      Type
  192.168.178.1         3c-a6-2f-11-22-33     dynamic
  192.168.178.113       02-42-0d-98-86-a7     dynamic
  192.168.178.255       ff-ff-ff-ff-ff-ff     static
";
        let table = parse_table(text);
        assert_eq!(table[&sensor()], sensor_mac());
        // The interface line names an address but no MAC.
        assert!(!table.contains_key(&Ipv4Addr::new(192, 168, 178, 10)));
    }

    #[test]
    fn unresolved_entries_are_skipped() {
        let text = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.178.200  0x1         0x0         00:00:00:00:00:00     *        eno1
";
        assert!(parse_table(text).is_empty());
    }

    #[test]
    fn rejects_what_is_not_a_mac_address() {
        for text in [
            "incomplete",
            "02:42:0d:98:86",
            "02:42:0d:98:86:a7:ff",
            "02:42:0d:98:86:a7x",
            "002:42:0d:98:86:a7",
            "02::0d:98:86:a7",
        ] {
            assert!(text.parse::<MacAddress>().is_err(), "{}", text);
        }
    }

    #[test]
    fn displays_as_lower_case_with_colons() {
        assert_eq!(sensor_mac().to_string(), "02:42:0d:98:86:a7");
    }
}
