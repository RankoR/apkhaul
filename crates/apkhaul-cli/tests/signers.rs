//! `apkhaul signers`

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;

#[cfg(test)]
mod common;

/// The list has a fixed address, so a proxy that refuses to connect stands in for the network.
#[test]
fn update_goes_through_the_proxy_and_says_why_it_fails() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
        let request = lines.next().unwrap();
        // The rest of the headers
        lines.find(String::is_empty).unwrap();
        let answer = b"HTTP/1.1 407 Who Are You\r\nContent-Length: 0\r\n\r\n";
        (&stream).write_all(answer).unwrap();
        request
    });

    let proxy = format!("http://{address}");
    let run = common::apkhaul(&["signers", "update", "--proxy", &proxy, "--format", "json"]);
    // Without this, the server would wait forever if the program didn't connect.
    let _ = TcpStream::connect(address);

    assert_eq!(server.join().unwrap(), "CONNECT github.com:443 HTTP/1.1");
    assert_eq!(run.code, Some(1), "{run:?}");
    assert_eq!(run.json()["error"]["kind"], "auth_required", "{run:?}");
}
