use orca_db::{Db, DbConfig, Error, SchemaAccess};

#[tokio::test]
async fn queued_write_respects_floor_even_before_migration_caller_resumes() -> orca_db::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Db::open(dir.path().join("pool.db"), DbConfig::default()).await?;
    db.write(|c| {
        Ok(c.execute_batch("CREATE VIRTUAL TABLE docs USING fts5(body); PRAGMA user_version=2")?)
    })
    .await?;
    let (access, write) = tokio::join!(biased; db.migrate(&[]),db.write(|c| Ok(c.execute("INSERT INTO docs VALUES('blocked')",[])?)));
    assert_eq!(access?, SchemaAccess::ReadOnly);
    assert!(matches!(write, Err(Error::SchemaReadOnly)));
    let count = db
        .read(|c| {
            assert!(c.execute("INSERT INTO docs VALUES('blocked')", []).is_err());
            Ok(c.query_row("SELECT count(*) FROM docs", [], |r| r.get::<_, i64>(0))?)
        })
        .await?;
    assert_eq!(count, 0);
    db.close().await
}
