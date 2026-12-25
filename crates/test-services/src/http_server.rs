use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub head: String,
    pub body: String,
}

#[derive(Debug)]
pub struct HttpServer {
    address: String,
    heard: Arc<Mutex<Vec<HttpRequest>>>,
}

impl HttpServer {
    pub fn answering(status: &str, body: &str) -> std::io::Result<HttpServer> {
        let (status, body) = (status.to_owned(), body.to_owned());
        HttpServer::answering_with(move |_| (status.clone(), body.clone()))
    }

    pub fn answering_with(
        mut answers: impl FnMut(&HttpRequest) -> (String, String) + Send + 'static,
    ) -> std::io::Result<HttpServer> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = format!("http://{}", listener.local_addr()?);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let hears = Arc::clone(&heard);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let Ok(request) = read_request(&stream) else {
                    continue;
                };
                let (status, body) = answers(&request);
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                hears
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(request);
                let _ = (&stream).write_all(answer.as_bytes());
            }
        });
        Ok(HttpServer { address, heard })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn heard(&self) -> Vec<HttpRequest> {
        self.heard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn read_request(stream: &TcpStream) -> std::io::Result<HttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if reader.read_line(&mut head)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, length)| length.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(HttpRequest {
        head,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}
