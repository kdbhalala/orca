#[cfg(unix)]
mod guest;

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    guest::run()
}
#[cfg(not(unix))]
fn main() {}
