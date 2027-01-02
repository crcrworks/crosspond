#![cfg(unix)]

//! The engine binary re-invoked as sudo's askpass helper fetches the password
//! from the private socket when the one-shot token matches, and exits without
//! printing anything otherwise.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};

fn askpass(socket: &str, token: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_zeron-engine"))
        .env("ZERON_SUDO_ASKPASS", "1")
        .env("ZERON_SUDO_ASKPASS_SOCKET", socket)
        .env("ZERON_SUDO_ASKPASS_TOKEN", token)
        .stdin(Stdio::null())
        .output()
        .expect("run zeron-engine as askpass")
}

fn serve(socket: &std::path::Path, expect: &str, secret: &[u8]) -> std::thread::JoinHandle<()> {
    let listener = UnixListener::bind(socket).unwrap();
    let expect = expect.to_owned();
    let secret = secret.to_vec();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        if line.trim_end_matches(['\r', '\n']) == expect {
            stream.write_all(&secret).unwrap();
        }
        stream.write_all(b"\n").unwrap();
        stream.flush().unwrap();
    })
}

#[test]
fn the_engine_binary_answers_the_right_token_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("askpass.sock");
    let socket_string = socket.to_string_lossy().into_owned();
    let server = serve(&socket, "one-shot-token", b"s3cret-pw");
    let out = askpass(&socket_string, "one-shot-token");
    server.join().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "s3cret-pw\n");
    assert!(out.stderr.is_empty(), "{out:?}");

    let socket = dir.path().join("wrong.sock");
    let socket_string = socket.to_string_lossy().into_owned();
    let server = serve(&socket, "right", b"s3cret-pw");
    let out = askpass(&socket_string, "wrong");
    server.join().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}
