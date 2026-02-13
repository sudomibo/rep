use crate::EntryType::{Directory, File, Symlink, Unknown};
use std::{
    cmp::PartialEq,
    env, fmt,
    fmt::Formatter,
    fs::{self},
    io,
    io::{BufRead, BufReader, prelude::*},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
};

const LISTENER_ADDR: &str = "127.0.0.1:8888";
const LISTENER_PROTOCOL: &str = "http://";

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

    // TODO refactor this mess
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
                    _ => {
                        if !intended_traversal(resource).unwrap_or(false) {
                            String::from("Nope") // TODO propagate as 403
                        } else {
                            let path = Path::new(resource);
                            if path.is_dir() {
                                html_ls(resource)
                            } else if path.is_file() {
                                // TODO file content instead of directory listing
                                String::from("TODO: File")
                            } else {
                                // TODO other
                                String::from("TODO")
                            }
                        }
                    }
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
            "{}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            status_line,
            content.len(),
            content
        ),
        None => format!("{}\r\nConnection: close\r\n\r\n", status_line),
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

fn intended_traversal(location: &str) -> io::Result<bool> {
    // intention is not to support traversing "above" the directory where the server is executed
    let cwd = env::current_dir()?.canonicalize()?;
    let canonicalized = fs::canonicalize(cwd.join(location))?;
    match canonicalized.starts_with(cwd) {
        true => Ok(true),
        false => Ok(false),
    }
}

fn html_ls(location: &str) -> String {
    let canonicalized = match fs::canonicalize(location) {
        Ok(path) => String::from(path.to_str().unwrap_or("?")),
        Err(_) => String::from("?"),
    };

    let mut table = String::new();
    match ls(location) {
        Ok(entries_result) => match entries_result {
            Some(entry) => {
                table.push_str("<table><tr><th>Type</th><th>Size</th><th>Name</th></tr>");
                for e in entry {
                    table.push_str(format!("<tr><td>{}</td>", e.0).as_str());
                    table.push_str(format!("<td>{}</td>", e.1).as_str());
                    table.push_str(
                        format!(
                            "<td><a href=\"{}{}/{}\">{}</a></td></tr>",
                            LISTENER_PROTOCOL, LISTENER_ADDR, e.2, e.3
                        )
                        .as_str(),
                    );
                }
                table.push_str("</table>");
            }
            None => {}
        },
        Err(_) => {
            eprintln!("Error getting entries");
        }
    }

    format!("<h1>{}</h1>{}", canonicalized, table)
}

#[derive(PartialEq)]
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

fn direntry_type_size(path: &Path) -> (EntryType, u64) {
    let metadata = fs::metadata(path);
    match metadata {
        Ok(metadata) => {
            if metadata.is_dir() {
                (Directory, metadata.len())
            } else if metadata.is_file() {
                (File, metadata.len())
            } else if metadata.is_symlink() {
                (Symlink, metadata.len())
            } else {
                (Unknown, 0)
            }
        }
        Err(_) => (Unknown, 0),
    }
}

fn ls(location: &str) -> io::Result<Option<Vec<(EntryType, u64, String, String)>>> {
    let mut entries: Vec<(EntryType, u64, String, String)> = Vec::new();
    let path = Path::new(location);
    if path.is_dir() {
        entries.push((
            Directory,
            direntry_type_size(path).1,
            String::from(fs::canonicalize(path)?.to_str().unwrap_or("./")),
            String::from("."),
        ));
        let below = fs::canonicalize(path.join("../"))?;
        entries.push((
            Directory,
            direntry_type_size(Path::new("../")).1,
            String::from(below.to_str().unwrap_or("../")),
            String::from(".."),
        ));
        for entry_result in fs::read_dir(location)? {
            let entry_name = entry_result?.path();
            let entry_type_size = direntry_type_size(&entry_name);
            match entry_name.file_name() {
                Some(file_name) => {
                    entries.push((
                        entry_type_size.0,
                        entry_type_size.1,
                        String::from(entry_name.to_str().unwrap()),
                        String::from(file_name.to_str().unwrap()),
                    ));
                }
                None => {
                    eprintln!(
                        "Could not get file_name for {}",
                        entry_name.to_str().unwrap_or("?")
                    );
                }
            }
        }
    } else {
        return Ok(None);
    }
    Ok(Some(entries))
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
