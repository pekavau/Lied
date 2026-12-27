//! Helpers shared by the integration tests: a migrated Postgres database
//! ([`test_db`]) and an object-storage bucket ([`test_bucket`]) per test. Each
//! file under `tests/` is its own crate and declares `mod common;`, so a
//! helper one of them does not use is not dead code in general.
//!
//! Starting a container and applying every migration costs seconds, so the
//! tests of one binary share the servers (#135) and get isolation from a
//! database, or a bucket, of their own.
#![allow(dead_code)]

use std::future::Future;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use sqlx::postgres::{PgPool, PgPoolOptions};

use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, Image, ImageExt};
use testcontainers_modules::postgres::Postgres;

/// The object store Lied ships with (#59): RustFS, pinned. The same tag as
/// `docker-compose.yml`; bump both together.
pub const OBJECT_STORE_IMAGE: &str = "rustfs/rustfs";
pub const OBJECT_STORE_TAG: &str = "1.0.5";

/// The test store's credentials.
pub const ACCESS_KEY: &str = "lied-test";
pub const SECRET_KEY: &str = "lied-test-secret";

/// Start a RustFS container and wait until it serves requests. Returns the
/// container (keep it alive for the test) and its S3 endpoint URL.
///
/// RustFS logs nothing when it becomes ready, so this waits for its start
/// line and then polls `/health/ready`.
pub async fn start_object_store() -> (ContainerAsync<GenericImage>, String) {
    let container = GenericImage::new(OBJECT_STORE_IMAGE, OBJECT_STORE_TAG)
        .with_exposed_port(9000.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Starting:"))
        .with_env_var("RUSTFS_ACCESS_KEY", ACCESS_KEY)
        .with_env_var("RUSTFS_SECRET_KEY", SECRET_KEY)
        .start()
        .await
        .expect("start object store");
    let port = container
        .get_host_port_ipv4(9000)
        .await
        .expect("object store port");
    let endpoint = format!("http://127.0.0.1:{port}");

    let health = format!("{endpoint}/health/ready");
    let client = reqwest::Client::new();
    for _ in 0..120 {
        if let Ok(response) = client.get(&health).send().await {
            if response.status().is_success() {
                return (container, endpoint);
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("object store at {endpoint} did not become ready");
}

/// A container shared by the tests running at the moment. Every test holds an
/// `Arc` of it; the last one to finish removes the container. A `static`
/// holding it for good would leak it, since statics are never dropped.
///
/// The container lives on a thread with a runtime of its own: each
/// `#[tokio::test]` has its own runtime, and the one that happened to start
/// the container ends before the others are done with it.
pub struct Server {
    /// The host port the service listens on.
    port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub type SharedServer = Arc<Server>;

impl Server {
    fn start<I, F>(start: impl FnOnce() -> F + Send + 'static) -> Self
    where
        I: Image + 'static,
        F: Future<Output = (ContainerAsync<I>, u16)>,
    {
        let (ready, port) = std::sync::mpsc::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("container runtime")
                .block_on(async move {
                    let (container, port) = start().await;
                    // Nobody listening means the test is gone: clean up.
                    if ready.send(port).is_ok() {
                        let _ = stopped.await;
                    }
                    container.rm().await.expect("remove container");
                });
        });
        Server {
            port: port.recv().expect("the container did not start"),
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// The live server in `slot`, or a new one.
    fn shared(slot: &Mutex<Weak<Server>>, start: impl FnOnce() -> Server) -> SharedServer {
        // A failed start panics while holding the lock; let the next test try.
        let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(server) = slot.upgrade() {
            return server;
        }
        let server = Arc::new(start());
        *slot = Arc::downgrade(&server);
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            // Wait, or the process may exit before the container is removed.
            let _ = thread.join();
        }
    }
}

/// The database every test's own is copied from: migrated, otherwise empty.
const TEMPLATE_DB: &str = "lied_template";

fn pg_url(port: u16, database: &str) -> String {
    format!("postgres://postgres:postgres@127.0.0.1:{port}/{database}")
}

async fn start_postgres() -> (ContainerAsync<Postgres>, u16) {
    let container = Postgres::default()
        .with_tag("16-alpine")
        // The image's default (no fsync), plus room for every parallel test's
        // pool.
        .with_cmd(["-c", "fsync=off", "-c", "max_connections=500"])
        .start()
        .await
        .expect("start postgres");
    let port = container.get_host_port_ipv4(5432).await.expect("pg port");

    let admin = PgPool::connect(&pg_url(port, "postgres"))
        .await
        .expect("connect to postgres");
    create_database(&admin, TEMPLATE_DB, "template1").await;
    admin.close().await;

    let template = PgPool::connect(&pg_url(port, TEMPLATE_DB))
        .await
        .expect("connect to the template");
    sqlx::migrate!("../migrations")
        .run(&template)
        .await
        .expect("migrations should apply cleanly");
    // A database with open connections cannot be copied.
    template.close().await;
    (container, port)
}

/// Both names come from this file; an identifier cannot be a bind parameter.
async fn create_database(admin: &PgPool, name: &str, template: &str) {
    sqlx::query(&format!("CREATE DATABASE {name} TEMPLATE {template}"))
        .execute(admin)
        .await
        .unwrap_or_else(|err| panic!("create database {name}: {err}"));
}

/// A freshly migrated database for one test, on a Postgres shared with the
/// other tests of the binary. Keep the server handle for as long as the pool
/// is used. Tests of the migrations themselves (`tests/migrations.rs`) start
/// their own container and run them from scratch.
pub async fn test_db() -> (SharedServer, PgPool) {
    static POSTGRES: Mutex<Weak<Server>> = Mutex::new(Weak::new());
    static NEXT: AtomicU32 = AtomicU32::new(0);

    let server = Server::shared(&POSTGRES, || Server::start(start_postgres));
    let name = format!("test_{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let admin = PgPool::connect(&pg_url(server.port, "postgres"))
        .await
        .expect("connect to postgres");
    create_database(&admin, &name, TEMPLATE_DB).await;
    admin.close().await;

    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&pg_url(server.port, &name))
        .await
        .expect("connect to the test database");
    (server, pool)
}

/// An object store shared with the other tests of the binary: the server
/// handle (keep it for the test), its endpoint, and a bucket name no other
/// test uses. The bucket is the test's to create.
pub async fn test_bucket() -> (SharedServer, String, String) {
    static STORE: Mutex<Weak<Server>> = Mutex::new(Weak::new());
    static NEXT: AtomicU32 = AtomicU32::new(0);

    let server = Server::shared(&STORE, || {
        Server::start(|| async {
            let (container, _) = start_object_store().await;
            let port = container
                .get_host_port_ipv4(9000)
                .await
                .expect("object store port");
            (container, port)
        })
    });
    let endpoint = format!("http://127.0.0.1:{}", server.port);
    let bucket = format!("lied-test-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    (server, endpoint, bucket)
}
