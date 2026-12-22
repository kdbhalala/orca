use orca_workbench::{FixtureDataSource, WorkspaceDataSource, palette::rank};
fn main() {
    let items = FixtureDataSource::benchmark(10000, 0)
        .load_snapshot()
        .workspaces;
    println!("{}", items[0].name);
    let start = std::time::Instant::now();
    for _ in 0..100 {
        std::hint::black_box(rank("ws0", &items));
    }
    println!("mean {:?}", start.elapsed() / 100);
}
