//! F-Droid repositories on this machine, which stand in for all stores.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aws_lc_rs::digest::{SHA256, digest};
use serde_json::{Map, json};
use tempfile::TempDir;

use super::apk::{Apk, Jar, P256};
use super::zip::Zip;
use super::{Run, command, run};

/// What a server sends.
#[derive(Clone)]
pub struct Reply {
    pub status: &'static str,
    pub header: &'static str,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: "200 OK",
            header: "",
            body: body.into(),
        }
    }

    pub fn error(status: &'static str) -> Self {
        Self {
            status,
            ..Self::ok("")
        }
    }

    /// The page of an anti-bot protection.
    pub fn challenge() -> Self {
        Self {
            header: "cf-mitigated: challenge\r\n",
            ..Self::error("403 Forbidden")
        }
    }
}

/// An HTTP server that runs until the tests end.
pub struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `answer` gets the path.
    pub fn start(answer: impl Fn(&str) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::default();
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                // It fails if the client goes away, as after an error.
                let _ = serve(&stream.unwrap(), &answer, &seen);
            }
        });
        Self { port, requests }
    }

    /// The URL without a path.
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The paths that were requested so far.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn serve(
    mut stream: &TcpStream,
    answer: impl Fn(&str) -> Reply,
    seen: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    let lines = BufReader::new(stream).lines();
    let lines: Vec<_> = lines
        .take_while(|line| line.as_ref().is_ok_and(|line| !line.is_empty()))
        .collect::<Result<_, _>>()?;
    let Some(path) = lines.first().and_then(|line| line.split(' ').nth(1)) else {
        return Ok(());
    };
    seen.lock().unwrap().push(path.to_owned());
    let Reply {
        status,
        header,
        body,
    } = answer(path);
    let len = body.len();
    let head =
        format!("HTTP/1.1 {status}\r\n{header}content-length: {len}\r\nconnection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)
}

pub fn sha256(data: &[u8]) -> String {
    let digest = digest(&SHA256, data);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The files of a repository with these APKs, by path.
pub fn files(apks: &[Apk]) -> Vec<(String, Vec<u8>)> {
    files_with_names(apks, version_name)
}

/// The same if the store has names of its own for the versions.
pub fn files_with_names(
    apks: &[Apk],
    version_name: fn(&Apk) -> Option<&'static str>,
) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    let mut packages = Map::new();
    for (number, apk) in apks.iter().enumerate() {
        let content = apk.build();
        let name = format!("/{number}.apk");
        let version = json!({
            "added": 1,
            "file": {"name": name, "sha256": sha256(&content), "size": content.len()},
            "manifest": {
                "versionName": version_name(apk),
                "versionCode": apk.version_code,
                "usesSdk": {"minSdkVersion": 21, "targetSdkVersion": 35},
                "nativecode": apk.abis,
            },
        });
        let package = packages.entry(apk.package);
        let package = package.or_insert_with(|| json!({"metadata": {}, "versions": {}}));
        package["versions"][number.to_string()] = version;
        files.push((name, content));
    }
    let index = json!({"repo": {"timestamp": 1}, "packages": packages});
    let index = index.to_string().into_bytes();
    let entry = json!({
        "timestamp": 1,
        "version": 20002,
        "index": {
            "name": "/index-v2.json",
            "sha256": sha256(&index),
            "size": index.len(),
            "numPackages": packages.len(),
        },
        "diffs": {},
    });
    let entry = entry.to_string();
    let jar = Zip::new().deflated("entry.json", &entry);
    let jar = Jar::new(&[("entry.json", entry.as_bytes())]).sign(jar, &[&P256]);
    files.push(("/entry.jar".into(), jar.build()));
    files.push(("/index-v2.json".into(), index));
    files
}

/// The name that the store and the package have in common.
fn version_name(apk: &Apk) -> Option<&'static str> {
    match apk.version_name {
        Some(super::apk::Value::Text(name)) => Some(name),
        _ => None,
    }
}

/// A server with these files.
pub fn repository(files: Vec<(String, Vec<u8>)>) -> Server {
    Server::start(move |path| {
        let file = files
            .iter()
            .find(|(name, _)| path == format!("/repo{name}"));
        file.map_or(Reply::error("404 Not Found"), |(_, content)| {
            Reply::ok(content.clone())
        })
    })
}

/// Stores called `first`, `second`, and so on, a configuration with them, and a directory for the
/// downloads.
pub struct Setup {
    pub home: TempDir,
    pub servers: Vec<Server>,
}

const IDS: [&str; 3] = ["first", "second", "third"];

impl Setup {
    pub fn new(servers: Vec<Server>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let ids = &IDS[..servers.len()];
        let mut config = format!("sources = {ids:?}\n");
        let fingerprint = P256.sha256().to_string().replace("sha256:", "");
        for (id, server) in ids.iter().zip(&servers) {
            let port = server.port;
            config += &format!(
                "[repositories.{id}]\n\
                 url = \"http://127.0.0.1:{port}/repo\"\n\
                 fingerprint = \"{fingerprint}\"\n"
            );
        }
        std::fs::write(home.path().join("config.toml"), config).unwrap();
        Self { home, servers }
    }

    /// One store with these APKs.
    pub fn with_apks(apks: &[Apk]) -> Self {
        Self::new(vec![repository(files(apks))])
    }

    pub fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = command(self.home.path(), args);
        command.current_dir(self.home.path());
        command.env("APKHAUL_CONFIG", "config.toml");
        command
    }

    pub fn run(&self, args: &[&str]) -> Run {
        self.run_with(args, "")
    }

    pub fn run_with(&self, args: &[&str], stdin: &str) -> Run {
        run(self.command(args), stdin)
    }

    /// Path of a new file.
    pub fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.home.path().join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    /// Downloads to `out` and returns what is there afterwards too.
    pub fn download(&self, args: &[&str]) -> (Run, Vec<String>) {
        let run = self.run(&[&["download", "--output-dir", "out"], args].concat());
        (run, self.downloaded())
    }

    /// Paths of all files in `out`, with `/` between the names.
    pub fn downloaded(&self) -> Vec<String> {
        let mut found = Vec::new();
        list(&self.home.path().join("out"), "", &mut found);
        found.sort_unstable();
        found
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.home.path().join("out").join(name)).unwrap()
    }
}

fn list(dir: &Path, prefix: &str, found: &mut Vec<String>) {
    for entry in dir.read_dir().into_iter().flatten() {
        let entry = entry.unwrap();
        let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
        if entry.file_type().unwrap().is_dir() {
            list(&entry.path(), &format!("{name}/"), found);
        } else {
            found.push(name);
        }
    }
}
