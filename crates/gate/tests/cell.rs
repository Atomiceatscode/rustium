//! Starts itself once more, shut in, and has that process try what it should
//! not be able to do.

#[cfg(windows)]
fn main() {
    use rustium_gate::{pack, unpack, Gate};
    use std::sync::mpsc::channel;

    const FLAG: &str = "inside";
    if let Some(ways) = std::env::args().find_map(|a| Some(a.strip_prefix("--inside=")?.to_string())) {
        let (from, to) = rustium_gate::joined(&ways).unwrap();
        let g = Gate::new(from, to, |_, _, _| None, || {});
        let file = g.ask::<String>("file", &()).unwrap();
        let (port, packets) = g.ask::<(u16, u16)>("port", &()).unwrap();
        let other = g.ask::<u32>("other", &()).unwrap();
        let home = std::env::var("USERPROFILE").unwrap();
        let could = [
            ("read a file", std::fs::read(&file).is_ok()),
            ("write a file", std::fs::write(file + "2", "x").is_ok()),
            ("look around", std::fs::read_dir(home).is_ok_and(|mut d| d.next().is_some())),
            ("reach this machine", std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()),
            ("start a program", std::process::Command::new("cmd").args(["/c", "exit"]).status().is_ok()),
            ("reach into another", other != 0 && reaches(other)),
            ("run itself", std::process::Command::new(std::env::current_exe().unwrap()).spawn().is_ok()),
        ];
        // This one may seem to work, but must not arrive.
        let _ = std::net::UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"x", ("127.0.0.1", packets)));
        let could: Vec<String> = could.into_iter().filter(|c| c.1).map(|c| c.0.to_string()).collect();
        g.ask::<()>("could", &could);
        return;
    }
    let file = std::env::temp_dir().join(format!("rustium-cell-{}", std::process::id()));
    std::fs::write(&file, "secret").unwrap();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let packets = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let packet_port = packets.local_addr().unwrap().port();
    packets.set_nonblocking(true).unwrap();
    // Another one that waits for something that never comes.
    let other = rustium_gate::start(&["wait".into()], FLAG).unwrap();
    let (from, to) = other.ways().unwrap();
    let _other_gate = Gate::new(from, to, |_, _, _| { std::thread::sleep(std::time::Duration::from_secs(60)); None }, || {});
    let other_id = other.id();
    let child = rustium_gate::start(&["some \"text\"".into()], FLAG).unwrap();
    let (from, to) = child.ways().unwrap();
    let (tx, rx) = channel::<Vec<String>>();
    let (tx, name) = (std::sync::Mutex::new(tx), file.to_string_lossy().into_owned());
    let g = Gate::new(from, to, move |_, topic, body| match topic {
        "file" => Some(pack(&name)),
        "other" => Some(pack(&other_id)),
        "port" => Some(pack(&(port, packet_port))),
        _ => {
            tx.lock().unwrap().send(unpack(body)?).unwrap();
            Some(Vec::new())
        }
    }, || {});
    let code = child.wait();
    drop(g);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(code, 0);
    assert_eq!(rx.try_recv().unwrap(), Vec::<String>::new(), "a process that was shut in could do this");
    assert!(packets.recv(&mut [0; 9]).is_err(), "a packet got out");
    println!("shut in: ok");
}
/// Whether another process, or a thread of it, can be tampered with.
#[cfg(windows)]
fn reaches(id: u32) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::*;
    // SAFETY: only asks for handles, and lists threads into a variable.
    unsafe {
        let mut any = OpenProcess(PROCESS_VM_READ, false, id).is_ok() || OpenProcess(PROCESS_VM_WRITE | PROCESS_VM_OPERATION, false, id).is_ok();
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return any };
        let mut t = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(all, &mut t).is_ok();
        while more {
            any |= t.th32OwnerProcessID == id && OpenThread(THREAD_SET_CONTEXT, false, t.th32ThreadID).is_ok();
            more = Thread32Next(all, &mut t).is_ok();
        }
        any
    }
}
#[cfg(not(windows))]
fn main() {}
