//! Servers for executor tests: a private certificate authority, an HTTPS
//! server that wants a client certificate from it, and a forward proxy.

use std::sync::Arc;

use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::exec::net::Proxies;
use crate::exec::{Context, Policy, http};

pub struct Pki {
  pub ca_pem: String,
  ca_der: CertificateDer<'static>,
  server_cert: CertificateDer<'static>,
  server_key: Vec<u8>,
  pub client_cert_pem: String,
  pub client_key_pem: String,
}

/// A CA, a server certificate for `localhost` and 127.0.0.1, and a client certificate,
/// both signed by it.
pub fn pki() -> Pki {
  let ca_key = KeyPair::generate().unwrap();
  let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
  ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
  ca_params
    .distinguished_name
    .push(rcgen::DnType::CommonName, "Acme Internal CA");
  let ca_cert = ca_params.self_signed(&ca_key).unwrap();
  let issuer = Issuer::new(ca_params, ca_key);

  let server_key = KeyPair::generate().unwrap();
  let server_cert = CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
    .unwrap()
    .signed_by(&server_key, &issuer)
    .unwrap();

  let client_key = KeyPair::generate().unwrap();
  let mut client_params = CertificateParams::new(Vec::<String>::new()).unwrap();
  client_params
    .distinguished_name
    .push(rcgen::DnType::CommonName, "ferricheck runner");
  client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
  let client_cert = client_params.signed_by(&client_key, &issuer).unwrap();

  Pki {
    ca_pem: ca_cert.pem(),
    ca_der: ca_cert.der().clone(),
    server_cert: server_cert.der().clone(),
    server_key: server_key.serialize_der(),
    client_cert_pem: client_cert.pem(),
    client_key_pem: client_key.serialize_pem(),
  }
}

pub fn ctx(allow_private: bool, proxies: Proxies) -> Context {
  Context {
    policy: Policy { allow_private },
    tls: http::TlsConfigs::new(&[]).unwrap(),
    proxies: Arc::new(proxies),
    ferridriver: "ferridriver".into(),
    wlandr: "wlandr".into(),
    work_dir: std::env::temp_dir(),
    egress: None,
    sandbox: None,
    session_switches: Arc::default(),
    worker_pool: None,
    process_tracker: None,
    file_opener: Arc::new(crate::hooks::StdFileOpener),
    bot_auth: None,
  }
}

/// Reads an HTTP/1.1 request head.
async fn read_head(stream: &mut (impl AsyncRead + Unpin)) -> String {
  let mut head = Vec::new();
  let mut buf = [0_u8; 1024];
  while !head.windows(4).any(|w| w == b"\r\n\r\n") {
    let n = stream.read(&mut buf).await.unwrap_or(0);
    if n == 0 {
      break;
    }
    head.extend_from_slice(&buf[..n]);
  }
  String::from_utf8_lossy(&head).into_owned()
}

/// Answers 200 with the request head it received as the body.
async fn echo(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> String {
  let head = read_head(stream).await;
  let response = format!(
    "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{head}",
    head.len()
  );
  let _ = stream.write_all(response.as_bytes()).await;
  let _ = stream.shutdown().await;
  head
}

/// An HTTPS server on 127.0.0.1 that requires a client certificate from
/// the test CA and echoes each request head; the heads also arrive on the
/// returned channel.
pub async fn mtls_server(pki: &Pki) -> (u16, mpsc::UnboundedReceiver<String>) {
  let mut roots = rustls::RootCertStore::empty();
  roots.add(pki.ca_der.clone()).unwrap();
  #[expect(
    deprecated,
    reason = "ferricheck uses rustls's ring crypto provider consistently across crates"
  )]
  let provider = Arc::new(rustls::crypto::ring::default_provider());
  let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
    .build()
    .unwrap();
  let mut config = rustls::ServerConfig::builder_with_provider(provider)
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_client_cert_verifier(verifier)
    .with_single_cert(
      vec![pki.server_cert.clone()],
      PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pki.server_key.clone())),
    )
    .unwrap();
  config.alpn_protocols = vec![b"http/1.1".to_vec()];
  let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let (sender, receiver) = mpsc::unbounded_channel();
  tokio::spawn(async move {
    loop {
      let Ok((socket, _)) = listener.accept().await else {
        return;
      };
      let (acceptor, sender) = (acceptor.clone(), sender.clone());
      tokio::spawn(async move {
        if let Ok(mut stream) = acceptor.accept(socket).await {
          let _ = sender.send(echo(&mut stream).await);
        }
      });
    }
  });
  (port, receiver)
}

/// A plain HTTP server echoing request heads.
pub async fn http_server() -> u16 {
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  tokio::spawn(async move {
    loop {
      let Ok((mut socket, _)) = listener.accept().await else {
        return;
      };
      tokio::spawn(async move {
        echo(&mut socket).await;
      });
    }
  });
  port
}

/// A forward proxy: `CONNECT` opens a tunnel, any other request is
/// answered by the proxy itself with the request line it received. Each
/// request line arrives on the returned channel.
pub async fn proxy() -> (u16, mpsc::UnboundedReceiver<String>) {
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let (sender, receiver) = mpsc::unbounded_channel();
  tokio::spawn(async move {
    loop {
      let Ok((mut socket, _)) = listener.accept().await else {
        return;
      };
      let sender = sender.clone();
      tokio::spawn(async move {
        let head = read_head(&mut socket).await;
        let line = head.lines().next().unwrap_or_default().to_owned();
        let _ = sender.send(line.clone());
        if let Some(target) = line.strip_prefix("CONNECT ").and_then(|rest| rest.split(' ').next()) {
          let Ok(mut upstream) = TcpStream::connect(target).await else {
            let _ = socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
            return;
          };
          let _ = socket.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await;
          let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
        } else {
          let body = format!("proxied {line}\n{head}");
          let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
          );
          let _ = socket.write_all(response.as_bytes()).await;
        }
      });
    }
  });
  (port, receiver)
}
