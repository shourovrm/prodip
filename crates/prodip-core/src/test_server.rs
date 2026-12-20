//! Tiny HTTP servers for tests, so no test reaches a real, paid API.
//! [`serve_once`] answers one request with a fixed reply; [`start`] answers
//! each request with the first route whose method and path match, and
//! records what it was sent.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Answers one request with `status_line` (such as `200 OK`) and `body`.
/// Returns the address and a handle that yields the raw request text.
pub async fn serve_once(
    status_line: &str,
    content_type: &str,
    body: &str,
) -> (String, JoinHandle<String>) {
    let (listener, address) = bind().await;
    let reply = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let request = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (head, body) = read_request(&mut stream).await;
        stream.write_all(reply.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        format!("{head}\r\n\r\n{body}")
    });
    (address, request)
}

#[derive(Debug, Clone)]
pub struct Route {
    /// Such as `POST /images`; a request matches when its line starts with it.
    pub method_and_path: String,
    pub status: u16,
    pub body: Vec<u8>,
}

impl Route {
    pub fn new(method_and_path: &str, status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            method_and_path: method_and_path.to_string(),
            status,
            body: body.into(),
        }
    }
}

/// Each request as `METHOD /path` followed by a newline and its body.
pub type Seen = Arc<Mutex<Vec<String>>>;

/// Starts the server and returns its address, such as `http://127.0.0.1:4711`.
pub async fn start(routes: Vec<Route>) -> (String, Seen) {
    let (listener, address) = bind().await;
    (address, serve(listener, routes))
}

/// The first half of [`start`], for routes that must name the address.
pub async fn bind() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    (listener, address)
}

pub fn serve(listener: TcpListener, routes: Vec<Route>) -> Seen {
    let seen: Seen = Arc::default();
    let recorder = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            answer(stream, &routes, &recorder).await;
        }
    });
    seen
}

async fn answer(mut stream: TcpStream, routes: &[Route], seen: &Seen) {
    let (head, body) = read_request(&mut stream).await;
    let request_line = head.lines().next().unwrap_or_default().to_string();
    seen.lock().unwrap().push(format!(
        "{}\n{body}",
        request_line.rsplit_once(' ').map_or("", |(start, _)| start)
    ));
    let route = routes
        .iter()
        .find(|route| request_line.starts_with(&format!("{} ", route.method_and_path)));
    let (status, body) = route.map_or((404, b"no route".to_vec()), |route| {
        (route.status, route.body.clone())
    });
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&body).await.unwrap();
    stream.shutdown().await.unwrap();
}

/// Answers successive requests with successive bodies, as an SSE stream:
/// the first request gets `bodies[0]`, the second `bodies[1]`, and so on.
pub async fn serve_sequence(bodies: Vec<String>) -> String {
    serve_sequence_seen(bodies).await.0
}

/// [`serve_sequence`], also recording each request's body.
pub async fn serve_sequence_seen(bodies: Vec<String>) -> (String, Seen) {
    let (listener, address) = bind().await;
    let seen: Seen = Arc::default();
    let recorder = Arc::clone(&seen);
    tokio::spawn(async move {
        for body in bodies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (_, request_body) = read_request(&mut stream).await;
            recorder.lock().unwrap().push(request_body);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });
    (address, seen)
}

async fn read_request(stream: &mut TcpStream) -> (String, String) {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let count = stream.read(&mut buffer).await.unwrap();
        bytes.extend_from_slice(&buffer[..count]);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n")
            && (body.len() >= content_length(head) || count == 0)
        {
            return (head.to_string(), body.to_string());
        }
    }
}

fn content_length(head: &str) -> usize {
    for line in head.lines() {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            return value.trim().parse().unwrap();
        }
    }
    0
}
