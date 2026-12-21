//! cargo run --release -p orca-state --example bench_t10
use orca_state::{
    import::{ImportOutcome, import_legacy_profile},
    paths::{DEFAULT_LOCAL_ORCA_PROFILE_ID as ID, legacy_data_file_path},
};
use std::{
    fs::File,
    io::{BufWriter, Write},
    time::Instant,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = legacy_data_file_path(root.path());
    let mut out = BufWriter::new(File::create(&source)?);
    let block = "x".repeat(1024 * 1024);
    write!(out, "{{")?;
    for i in 0..100 {
        if i > 0 {
            write!(out, ",")?
        }
        write!(out, r#""domain{i}":{{"payload":"{block}"}}"#)?;
    }
    write!(out, "}}")?;
    out.flush()?;
    drop(out);
    let bytes = source.metadata()?.len();
    let start = Instant::now();
    let result = import_legacy_profile(root.path(), ID).await?;
    let elapsed = start.elapsed();
    assert!(matches!(
        result,
        ImportOutcome::Imported { domains: 100, .. }
    ));
    assert_eq!(
        import_legacy_profile(root.path(), ID).await?,
        ImportOutcome::Existing
    );
    println!("{bytes} bytes in {elapsed:?}");
    Ok(())
}
