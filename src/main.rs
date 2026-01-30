use crate::EntryType::{Directory, File, Symlink, Unknown};
use std::fmt::Formatter;
use std::{
    fmt,
    fs::{self},
    io,
    io::{BufRead, BufReader, prelude::*},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread,
};

const LISTENER_ADDR: &str = "127.0.0.1:8888";

fn main() {
    http_ui();
}

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Worker {
    thread: Option<thread::JoinHandle<()>>,
}
struct ThreadPool {
    workers: Vec<Worker>,
    sender: Option<mpsc::Sender<Job>>,
}

/// ThreadPool and Worker implementation is based on the tutorial example in Chapter 21 of
/// The Rust Programming Language by Steve Klabnik, Carol Nichols, and Chris Krycho et al.
impl ThreadPool {
    fn new(size: usize) -> ThreadPool {
        assert!(size > 0);

        let (sender, receiver) = mpsc::channel();
        let receiver = Arc::new(Mutex::new(receiver));
        let mut workers = Vec::with_capacity(size);
        for _id in 0..size {
            workers.push(Worker::new(Arc::clone(&receiver)));
        }

        ThreadPool {
            workers,
            sender: Some(sender),
        }
    }

    fn execute<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let job = Box::new(f);
        self.sender.as_ref().unwrap().send(job).unwrap();
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        drop(self.sender.take());

        for worker in &mut self.workers {
            if let Some(thread) = worker.thread.take() {
                thread.join().unwrap();
            }
        }
    }
}

impl Worker {
    fn new(receiver: Arc<Mutex<mpsc::Receiver<Job>>>) -> Worker {
        let thread = thread::spawn(move || {
            loop {
                let message = receiver.lock().unwrap().recv();

                match message {
                    Ok(job) => {
                        job();
                    }
                    Err(_) => {
                        break;
                    }
                }
            }
        });

        Worker {
            thread: Some(thread),
        }
    }
}

fn http_ui() {
    let listener = TcpListener::bind(LISTENER_ADDR).unwrap();
    let pool = ThreadPool::new(10);

    for stream in listener.incoming() {
        let stream = stream.unwrap();
        pool.execute(|| {
            handle_http_connection(stream);
        });
    }
}

fn handle_http_connection(mut stream: TcpStream) {
    let reader = BufReader::new(&stream);
    let http_request: Vec<_> = reader
        .lines()
        .map(|result| result.unwrap())
        .take_while(|line| !line.is_empty())
        .collect();

    let mut content = None;
    let status_line = {
        if !http_request.is_empty() {
            let request_line = http_request.get(0).unwrap().as_str();
            if request_line.starts_with("GET /") && request_line.ends_with(" HTTP/1.1") {
                let resource = request_line
                    .strip_prefix("GET /")
                    .unwrap()
                    .strip_suffix(" HTTP/1.1")
                    .unwrap();

                let listing = match resource.len() {
                    0 => html_ls("./"),
                    _ => html_ls(resource),
                };
                content = Some(format!("{}{}{}", html_header(), listing, html_footer()));
                "HTTP/1.1 200 OK"
            } else {
                "HTTP/1.1 400 Bad Request"
            }
        } else {
            "HTTP/1.1 400 Bad Request"
        }
    };

    let http_response = match content {
        Some(content) => format!(
            "{}\r\nContent-Length: {}\r\n\r\n{}",
            status_line,
            content.len(),
            content
        ),
        None => format!("{}\r\n\r\n", status_line),
    };
    stream.write_all(http_response.as_bytes()).unwrap();
}

fn html_header() -> String {
    let mut header = String::new();
    header.push_str("<!DOCTYPE html><html><head><meta charset=\"utf-8\">");
    header.push_str("<title>rep</title></head><body>");
    header
}

fn html_footer() -> String {
    let mut footer = String::new();
    footer.push_str("</body></html>");
    footer
}

fn html_ls(location: &str) -> String {
    let mut table = String::new();
    let entries = ls(location).unwrap_or(Vec::new());
    table.push_str("<table><tr><th>Type</th><th>Name</th></tr>");
    for entry in entries {
        table.push_str(
            format!(
                "<tr><td>{0}</td><td><a href=\"{1}\">{1}</a></td></tr>",
                entry.0, entry.1
            )
            .as_str(),
        );
    }
    table.push_str("</table>");
    table
}

enum EntryType {
    Directory,
    File,
    Symlink,
    Unknown,
}

impl fmt::Display for EntryType {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Directory => write!(f, "d"),
            File => write!(f, "-"),
            Symlink => write!(f, "l"),
            Unknown => write!(f, "?"),
        }
    }
}

fn ls(location: &str) -> io::Result<Vec<(EntryType, String)>> {
    let mut entries: Vec<(EntryType, String)> = Vec::new();

    for entry_result in fs::read_dir(location)? {
        let entry_name = entry_result?.path();
        let metadata = fs::metadata(&entry_name)?;
        let entry_type: EntryType = {
            if metadata.is_file() {
                File
            } else if metadata.is_dir() {
                Directory
            } else if metadata.is_symlink() {
                Symlink
            } else {
                Unknown
            }
        };
        entries.push((entry_type, String::from(entry_name.to_str().unwrap())));
    }

    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entrytype_display_match_directory() {
        assert_eq!(format!("{}", Directory), "d");
    }

    #[test]
    fn entrytype_display_match_file() {
        assert_eq!(format!("{}", File), "-");
    }

    #[test]
    fn entrytype_display_match_symlink() {
        assert_eq!(format!("{}", Symlink), "l");
    }

    #[test]
    fn entrytype_display_match_unknown() {
        assert_eq!(format!("{}", Unknown), "?");
    }
}
