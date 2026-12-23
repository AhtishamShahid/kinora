//! Resolve a request file in this process: `resolve <request.json> <response.json> [repeat]`.
//! Prints the time and the process's peak memory; for comparing with the child process.
#![allow(clippy::unwrap_used)]

fn main() {
    let mut args = std::env::args().skip(1);
    let (input, output) = (args.next().unwrap(), args.next().unwrap());
    let repeat: u32 = args.next().map_or(1, |n| n.parse().unwrap());
    let request: presenton_smart::Request = serde_json::from_slice(&std::fs::read(input).unwrap()).unwrap();
    let start = std::time::Instant::now();
    for _ in 0..repeat {
        let response = presenton_smart::resolve(&request, &presenton_smart::Limits::default()).unwrap();
        std::fs::write(&output, serde_json::to_vec_pretty(&response).unwrap()).unwrap();
    }
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status.lines().find(|l| l.starts_with("VmHWM")).unwrap_or("");
    eprintln!("{:.1} ms per run, {peak}", start.elapsed().as_secs_f64() * 1000.0 / f64::from(repeat));
}
