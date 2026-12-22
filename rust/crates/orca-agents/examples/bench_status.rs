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

    let scanned: Vec<_> = frames
        .iter()
        .map(|frame| {
            events.clear();
            scanner.scan(frame, &mut events);
            events.clone()
        })
        .collect();

    let iterations = 10_000usize;
    // Machine alone (the limit), then with the byte scan the terminal already does.
    for with_scan in [false, true] {
        let start = Instant::now();
        for i in 0..iterations {
            let frame = i % frames.len();
            if with_scan {
                events.clear();
                scanner.scan(frames[frame], &mut events);
            }
            let batch = if with_scan { &events } else { &scanned[frame] };
            for ev in batch {
                black_box(machine.handle_osc_event(ev, (i as i64) * 10));
            }
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        println!("10,000 status events (scan: {with_scan}): {ms:.3} ms");
    }
}
