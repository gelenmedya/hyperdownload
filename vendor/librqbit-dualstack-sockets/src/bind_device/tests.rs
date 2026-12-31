use std::{net::SocketAddr, time::Duration};

use network_interface::{NetworkInterface, NetworkInterfaceConfig};
use tokio::time::timeout;

use crate::{BindDevice, ConnectOpts, tcp_connect};

pub fn find_localhost_name() -> String {
    let nics = NetworkInterface::show().unwrap();
    nics.into_iter()
        .find(|nic| nic.addr.iter().any(|a| a.ip().is_loopback()))
        .map(|nic| nic.name)
        .expect("expected to find loopback interface")
}

const TIMEOUT: Duration = Duration::from_secs(1);

#[cfg(not(windows))]
#[tokio::test]
async fn test_bind_to_device() {
    let bd_name = find_localhost_name();
    println!("localhost interface name: {bd_name}");
    let bd = BindDevice::new_from_name(&bd_name).expect("expected to create BindDevice");
    println!("bd: {bd:?}");
    let test_addr: SocketAddr = "1.1.1.1:80".parse().unwrap();
    drop(
        timeout(TIMEOUT, tcp_connect(test_addr, ConnectOpts::default()))
            .await
            .expect("unexpected timeout")
            .expect("expected to connect without BD"),
    );

    println!("connected successfully. now will try with bind_device");

    let res = timeout(
        TIMEOUT,
        tcp_connect(
            test_addr,
            ConnectOpts {
                bind_device: Some(&bd),
                ..Default::default()
            },
        ),
    )
    .await;

    #[cfg(target_os = "macos")]
    match &res {
        Ok(Ok(_)) => panic!("expected an error"),
        Ok(Err(e)) => {
            println!("error: {e:#}");
        }
        Err(_) => {
            panic!("unexpected timeout")
        }
    }

    #[cfg(not(target_os = "macos"))]
    match &res {
        Ok(Ok(_)) => panic!("expected an error"),
        Ok(Err(e)) => {
            println!("error: {e:#}");
        }
        Err(_) => {
            println!(
                "timeout, this is expected on linux, as SO_BINDTODEVICE would route the packet via lo"
            )
        }
    }
}

#[cfg(windows)]
#[test]
fn test_windows_bind_device_rejects_missing_and_empty() {
    assert!(BindDevice::new_from_name("").is_err());
    assert!(BindDevice::new_from_name("   ").is_err());
    assert!(BindDevice::new_from_name("NonExistentAdapter_XYZ_99999").is_err());
}

#[cfg(windows)]
#[tokio::test]
async fn test_windows_bind_device_loopback_and_socket_opts() {
    let bd_name = find_localhost_name();
    let bd = BindDevice::new_from_name(&bd_name).expect("loopback adapter should resolve");
    assert!(bd.index().get() > 0);
    assert!(
        bd.ipv4_addr().is_some() || bd.ipv6_addr().is_some(),
        "loopback adapter should have at least one IP address"
    );

    // Case-insensitive lookup should match the same adapter index.
    let bd_lower = BindDevice::new_from_name(&bd_name.to_lowercase())
        .expect("case-insensitive lookup should succeed");
    assert_eq!(bd.index(), bd_lower.index());

    // Binding an IPv4 socket sets IP_UNICAST_IF without error.
    let v4 = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .unwrap();
    bd.bind_sref(&v4, false).expect("IPv4 IP_UNICAST_IF should succeed");

    // Binding an IPv6 dual-stack socket sets IPV6_UNICAST_IF and IP_UNICAST_IF without error.
    let v6 = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .unwrap();
    v6.set_only_v6(false).unwrap();
    bd.bind_sref(&v6, true).expect("dual-stack IPV6/IP_UNICAST_IF should succeed");

    // Connecting to loopback via a loopback-bound socket succeeds.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stream = timeout(
        TIMEOUT,
        tcp_connect(
            addr,
            ConnectOpts {
                bind_device: Some(&bd),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("loopback connect timed out")
    .expect("loopback connect with BindDevice should succeed");
    drop(stream);
}
