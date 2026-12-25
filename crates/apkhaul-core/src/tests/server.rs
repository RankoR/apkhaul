//! An HTTP server that answers with whatever a test wants, malformed responses included.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::JoinHandle;
use url::Url;

use crate::config::{Config, ConfigLayer};
use crate::http::{HttpClient, RetryPolicy};

/// A request as the server saw it.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    /// Method and target.
    pub(crate) line: String,
    headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Request {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// First byte of a `Range` header, or 0 without one.
    pub(crate) fn offset(&self) -> usize {
        self.header("range").map_or(0, |range| {
            let range = range.strip_prefix("bytes=").unwrap();
            range.strip_suffix('-').unwrap().parse().unwrap()
        })
    }
}

/// What the server sends before it closes the connection.
#[derive(Clone, Debug)]
pub(crate) struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    pause: Duration,
    hang_up: bool,
}

impl Reply {
    /// A complete response with `Content-Length`.
    pub(crate) fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        let body = body.into();
        let len = body.len();
        Self::without_length(status, body).with("content-length", len)
    }

    /// A response that ends where the connection does.
    pub(crate) fn without_length(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            pause: Duration::ZERO,
            hang_up: false,
        }
    }

    /// No response at all: the connection is just closed.
    pub(crate) fn hang_up() -> Self {
        Self {
            hang_up: true,
            ..Self::new(0, "")
        }
    }

    /// The rest of `content` as a `206` response.
    pub(crate) fn rest_of(content: &[u8], offset: usize) -> Self {
        let len = content.len();
        let range = format!("bytes {offset}-{}/{len}", len - 1);
        Self::new(206, &content[offset..]).with("content-range", range)
    }

    pub(crate) fn with(mut self, name: &str, value: impl ToString) -> Self {
        self.headers.push((name.to_owned(), value.to_string()));
        self
    }

    /// Closes the connection after this many bytes of the body.
    pub(crate) fn cut_to(mut self, len: usize) -> Self {
        self.body.truncate(len);
        self
    }

    pub(crate) fn body(&self) -> &[u8] {
        &self.body
    }

    /// Waits before the response.
    pub(crate) fn after(mut self, pause: Duration) -> Self {
        self.pause = pause;
        self
    }
}

pub(crate) struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
    task: JoinHandle<()>,
}

impl Server {
    /// Starts a server. The handler gets the number of the request, counted from 0.
    pub(crate) async fn start(
        handler: impl Fn(usize, &Request) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(handler);
        let task = tokio::spawn({
            let requests = Arc::clone(&requests);
            async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let (requests, handler) = (Arc::clone(&requests), Arc::clone(&handler));
                    tokio::spawn(async move {
                        // The client may hang up at any point.
                        let _ = serve(stream, &requests, &*handler).await;
                    });
                }
            }
        });
        Self {
            port,
            requests,
            task,
        }
    }

    pub(crate) fn url(&self, path: &str) -> Url {
        format!("http://127.0.0.1:{}{path}", self.port)
            .parse()
            .unwrap()
    }

    pub(crate) fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(
    stream: TcpStream,
    requests: &Mutex<Vec<Request>>,
    handler: &(impl Fn(usize, &Request) -> Reply + Send + Sync),
) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    if stream.fill_buf().await?.first() == Some(&5) {
        accept_socks5(&mut stream).await?;
    }
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await?;
        match line.trim_end() {
            "" => break,
            line => lines.push(line.to_owned()),
        }
    }
    if lines.is_empty() {
        return Ok(());
    }
    let mut request = Request {
        line: lines[0].trim_end_matches(" HTTP/1.1").to_owned(),
        headers: lines[1..]
            .iter()
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
            .collect(),
        body: Vec::new(),
    };
    if let Some(len) = request.header("content-length") {
        request.body = vec![0; len.parse().unwrap()];
        stream.read_exact(&mut request.body).await?;
    }
    let number = {
        let mut requests = requests.lock().unwrap();
        requests.push(request.clone());
        requests.len() - 1
    };

    let reply = handler(number, &request);
    tokio::time::sleep(reply.pause).await;
    if reply.hang_up {
        return Ok(());
    }
    let mut head = format!("HTTP/1.1 {} Reason\r\nconnection: close\r\n", reply.status);
    for (name, value) in &reply.headers {
        head += &format!("{name}: {value}\r\n");
    }
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(b"\r\n").await?;
    stream.write_all(&reply.body).await?;
    stream.shutdown().await
}

/// Plays a SOCKS5 proxy that connects every request to this server.
async fn accept_socks5(stream: &mut BufReader<TcpStream>) -> std::io::Result<()> {
    let methods = [stream.read_u8().await?, stream.read_u8().await?][1];
    stream.read_exact(&mut vec![0; methods.into()]).await?;
    stream.write_all(&[5, 0]).await?;
    let mut head = [0; 5];
    stream.read_exact(&mut head).await?;
    let address_left = match head[3] {
        1 => 3,
        3 => head[4].into(),
        _ => 15,
    };
    stream.read_exact(&mut vec![0; address_left + 2]).await?;
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

/// Part of the content that a request asks for.
pub(crate) fn part(content: &[u8], request: &Request) -> Reply {
    let (start, last) = range(content, request);
    let len = content.len();
    Reply::new(206, &content[start..=last])
        .with("content-range", format!("bytes {start}-{last}/{len}"))
}

/// First and last byte that a request asks for.
pub(crate) fn range(content: &[u8], request: &Request) -> (usize, usize) {
    let range = request.header("range").unwrap();
    let (start, last) = range
        .strip_prefix("bytes=")
        .unwrap()
        .split_once('-')
        .unwrap();
    let len = content.len();
    if start.is_empty() {
        (len.saturating_sub(last.parse().unwrap()), len - 1)
    } else {
        (start.parse().unwrap(), last.parse().unwrap())
    }
}

/// Configuration from TOML only.
pub(crate) fn config(toml: &str) -> Config {
    ConfigLayer::from_toml(toml).unwrap().into()
}

/// Client that repeats a request up to three times almost without a pause and ignores the proxy
/// settings of the machine.
pub(crate) fn client(config: &Config) -> HttpClient {
    let retry = RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_secs(5),
    };
    client_with(config, retry)
}

pub(crate) fn client_with(config: &Config, retry: RetryPolicy) -> HttpClient {
    let builder = reqwest::Client::builder().no_proxy();
    HttpClient::build(builder, config, "test", retry).unwrap()
}

/// Port on this machine where nobody listens, as long as the socket keeps it reserved.
pub(crate) fn unused_port() -> (TcpSocket, u16) {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}
