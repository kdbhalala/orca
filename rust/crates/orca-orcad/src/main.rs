//! Headless Orca daemon binary.

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    println!("orca-orcad {}", env!("CARGO_PKG_VERSION"));
}
