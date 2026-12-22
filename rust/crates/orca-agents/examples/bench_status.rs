use std::hint::black_box;
use std::time::Instant;

use orca_agents::status::TerminalStatusMachine;
use orca_terminal::OscScanner;

fn main() {
    let mut scanner = OscScanner::new();
    let mut machine = TerminalStatusMachine::new();
    let mut events = Vec::with_capacity(4);

    let frames: &[&[u8]] = &[
        b"\x1b]7501;state=working:app=claude-code:progress=25\x07",
        b"\x1b]7501;state=working:app=claude-code:progress=50\x07",
        b"\x1b]7501;state=blocked:kind=permission:app=claude-code\x07",
        b"\x1b]7501;state=done:app=claude-code\x07",
        b"\x1b]9999;{\"state\":\"working\",\"agentType\":\"codex\",\"toolName\":\"Bash\"}\x07",
        b"\x1b]9999;{\"state\":\"done\"}\x07",
        b"\x1b]2;\xe2\xa0\x8b Codex\x07",
        b"\x1b]2;Codex ready\x07",
    ];

    let iterations = 10_000usize;
    let start = Instant::now();
    for i in 0..iterations {
        events.clear();
        scanner.scan(frames[i % frames.len()], &mut events);
        let now_ms = (i as i64) * 10;
        for ev in &events {
            black_box(machine.handle_osc_event(ev, now_ms));
        }
    }
    let elapsed = start.elapsed();
    let ms = elapsed.as_secs_f64() * 1000.0;
    let ns_per = elapsed.as_nanos() as f64 / iterations as f64;
    println!("10,000 status events: {ms:.3} ms ({ns_per:.1} ns/event)");
}
