use orca_rpc::*;
use serde_json::Value;
use std::{io, sync::Arc};
struct Stub;
impl Dispatch for Stub {
    async fn call(&self, method: &str, _: Value, _: Caller) -> Result<Value, RpcError> {
        if method == "status.get" {
            Ok(Value::Null)
        } else {
            Err(RpcError::new("not_implemented", "Not implemented"))
        }
    }
}
#[tokio::main(worker_threads = 2)]
async fn main() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let registry = Arc::new(MemoryRegistry::default());
    let (_, token) = registry.pair(Scope::Mobile)?;
    let _server = Server::start(dir.path(), "test".into(), Some(0), Stub, registry).await?;
    println!("{}", dir.path().join("orca-runtime.json").display());
    println!("{token}");
    tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new())).await??;
    Ok(())
}
