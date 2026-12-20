use super::*;
use tokio::{io::AsyncWriteExt, net::TcpListener};

const PEER: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

#[test]
fn text_addresses_ports_and_unknown() {
    for line in [
        "PROXY TCP4 192.0.2.3 198.51.100.1 0 65535\r\n",
        "PROXY TCP6 ::ffff:192.0.2.3 ::1 24000 25565\r\n",
    ] {
        assert_eq!(
            parse_v1(line.as_bytes(), PEER).unwrap().to_string(),
            "192.0.2.3"
        );
    }
    assert_eq!(parse_v1(b"PROXY UNKNOWN ignored\r\n", PEER).unwrap(), PEER);
    for line in [
        "PROXY TCP4 10.1.1.1 ::1 1 2\r\n",
        "PROXY TCP6 127.0.0.1 ::1 1 2\r\n",
        "PROXY TCP4 10.1.1.1 10.2.2.2 +1 2\r\n",
        "PROXY TCP4 10.1.1.1 10.2.2.2 01 2\r\n",
        "PROXY TCP4 10.1.1.1 10.2.2.2 1 65536\r\n",
        "PROXY  TCP4 10.1.1.1 10.2.2.2 1 2\r\n",
        "PROXY TCP6 ::1 ::1 1 2 extra\r\n",
        "PROXY UNKNOWN\n",
        "PROXY UNKNOWNX\r\n",
    ] {
        assert!(parse_v1(line.as_bytes(), PEER).is_err(), "{line:?}");
    }
}

#[test]
fn binary_addresses_and_length_delimited_extensions() {
    let source = "2001:db8::1".parse::<Ipv6Addr>().unwrap();
    let mut body = Vec::from(source.octets());
    body.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
    body.extend_from_slice(&[0x01, 0x02, 0x63, 0xdd]);
    for length in 0..body.len() {
        assert!(parse_v2(0x21, 0x21, &body[..length], PEER).is_err());
    }
    body.extend_from_slice(&[0x04, 0, 0, 0xe0, 0, 2, 1, 2]);
    assert_eq!(
        parse_v2(0x21, 0x21, &body, PEER).unwrap(),
        IpAddr::V6(source)
    );
    assert_eq!(parse_v2(0x20, 0x21, &body, PEER).unwrap(), PEER);
    assert_eq!(parse_v2(0x21, 0, &[], PEER).unwrap(), PEER);
    for (command, family) in [(0x11, 0x11), (0x22, 0), (0x21, 0x12), (0x21, 0x31)] {
        assert!(parse_v2(command, family, &body, PEER).is_err());
    }
    for rest in [&[1][..], &[1, 0], &[1, 0, 1], &[1, 255, 255, 0]] {
        let mut ipv4 = vec![0; 12];
        ipv4.extend_from_slice(rest);
        assert!(parse_v2(0x21, 0x11, &ipv4, PEER).is_err());
    }
}

async fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    (client, listener.accept().await.unwrap().0)
}

fn settings() -> Settings {
    toml::from_str("proxy_protocol = true\ntrusted_proxies = ['127.0.0.0/8','2001:db8::/32']")
        .unwrap()
}

#[tokio::test]
async fn split_headers_do_not_consume_minecraft_bytes() {
    let mut binary = Vec::from(*SIGNATURE);
    binary.extend_from_slice(&[0x21, 0x11, 0, 12, 192, 0, 2, 4, 192, 0, 2, 2, 1, 2, 3, 4]);
    let line = b"PROXY TCP4 192.0.2.4 192.0.2.2 1234 25565\r\n";
    for header in [line.as_slice(), binary.as_slice()] {
        for split in [0, 1, 11, 12, header.len() - 1] {
            let (mut client, mut server) = sockets().await;
            let (tx, rx) = watch::channel(false);
            let config = settings();
            let send = async {
                client.write_all(&header[..split]).await.unwrap();
                tokio::task::yield_now().await;
                let bytes = [&header[split..], &[0x02, 0x00, 0x01]].concat();
                client.write_all(&bytes).await.unwrap();
                client.shutdown().await.unwrap();
            };
            let ((), addr) = tokio::join!(send, client_ip(&mut server, &config, rx));
            assert_eq!(addr.unwrap().to_string(), "192.0.2.4");
            let mut trailing = Vec::new();
            server.read_to_end(&mut trailing).await.unwrap();
            assert_eq!(trailing, [2, 0, 1]);
            drop(tx);
        }
    }
}

#[tokio::test]
async fn direct_mode_and_untrusted_transport_never_consume_a_header() {
    let (mut client, mut server) = sockets().await;
    let (_tx, rx) = watch::channel(false);
    client.write_all(b"PROXY UNKNOWN\r\n").await.unwrap();
    let mut config = settings();
    config.trusted_proxies.remove(0);
    assert_eq!(
        client_ip(&mut server, &config, rx.clone())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    config.proxy_protocol = false;
    assert_eq!(client_ip(&mut server, &config, rx).await.unwrap(), PEER);
    assert_eq!(server.read_u8().await.unwrap(), b'P');
}

#[tokio::test]
async fn bounded_header_and_shutdown() {
    let mut oversized = Vec::from(*SIGNATURE);
    oversized.extend_from_slice(&[0x21, 0x11, 0x10, 1]);
    let mut long = Vec::from(b"PROXY UNKNOWN ".as_slice());
    long.resize(MAX_LINE, b'a');
    for invalid in [oversized, long, vec![0x10]] {
        let (mut client, mut server) = sockets().await;
        client.write_all(&invalid).await.unwrap();
        let (_tx, rx) = watch::channel(false);
        let error = client_ip(&mut server, &settings(), rx).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
    let (_client, mut server) = sockets().await;
    let (tx, rx) = watch::channel(false);
    let cancel = async {
        tokio::task::yield_now().await;
        tx.send(true).unwrap();
    };
    let config = settings();
    let (_, result) = tokio::join!(cancel, client_ip(&mut server, &config, rx));
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
}
