# MyGS LAN discovery

`_mygs._udp.local.` announces only a display name, stream port, protocol version and
SHA-256 certificate fingerprint. Discovery is untrusted metadata: it never supplies
credentials, pairing tokens, certificate trust, or permission to launch games.

Implemented API:
- `announce(name: &str, bind_addr: IpAddr, port: u16, fingerprint: &str)
  -> Result<Option<Announcer>>`; loopback binding returns None by default.
- `browse(timeout: Duration) -> Result<Vec<DiscoveredHost>>`; deadline and results
  bounded, IPv4/IPv6 addresses preserved, duplicate host records merged.
- Announcer drop unregisters and shuts down its daemon; `stop().await` waits for
  bounded completion when explicit shutdown verification is needed.

Implementation uses mdns-sd 0.21 (Apache-2.0 OR MIT), as published in its crate
metadata. Primary API reference: https://docs.rs/mdns-sd/latest/mdns_sd/.


The announced instance is derived from a fingerprint prefix; display name stays in
TXT. Wildcard binds advertise only the matching IP family on non-loopback interfaces.
Specific binds advertise only the selected address/interface. IPv6 link-local
endpoints preserve the receiving interface scope ID. Loopback-only hosts advertise
nothing. Browse filters unusable destinations and unsupported protocol versions.

Bounds: 100 ms–30 s scan duration, 4096 processed events, 256 candidate records,
128 merged hosts and 16 addresses per host. Parsed TXT is limited to the three
specified fields. These application limits do not constitute a proof of an upstream
mDNS daemon's memory behavior under an adversarial multicast flood.

Verification: six pure/validation/loopback tests pass; explicit real-LAN test passed
on this host, resolving the test announcement and confirming removal after stop.
Run the multicast test with:

`cargo test -p mygs-discovery --test lan -- --ignored --nocapture`

No interface, firewall or network configuration is changed by these tests. Discovery
works on networks carrying local multicast; manual address entry remains necessary
when multicast is filtered or when reaching a host through a routed VPN. A claimed
fingerprint is a comparison hint only: onboarding still needs independently trusted
certificate material and credentials, and an mDNS result cannot mark itself trusted.
