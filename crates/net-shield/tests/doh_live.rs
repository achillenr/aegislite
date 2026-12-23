#![forbid(unsafe_code)]

use net_shield::{DohEndpoint, DohResolver};

#[tokio::test]
#[ignore = "requires live internet access to Quad9 DoH"]
async fn quad9_doh_resolves_example_com_over_tls() {
    let resolver = match DohResolver::new(&DohEndpoint::Quad9) {
        Ok(r) => r,
        Err(e) => panic!("DohResolver::new failed: {e}"),
    };
    let ips = match resolver.resolve_host("example.com").await {
        Ok(ips) => ips,
        Err(e) => panic!("Quad9 DoH lookup failed: {e}"),
    };
    assert!(
        !ips.is_empty(),
        "Quad9 DoH must return at least one IP for example.com"
    );
    assert!(ips.iter().all(|ip| !ip.is_loopback()));
}
