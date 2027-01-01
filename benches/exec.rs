use bencher::{Bencher, benchmark_group, benchmark_main};
use rusqlite::Connection;

fn bench_execute_str(b: &mut Bencher) {
    let db = Connection::open_in_memory().unwrap();
    let sql = "PRAGMA user_version=1";
    b.iter(|| db.execute(sql, []).unwrap());
}
fn bench_execute_cstr(b: &mut Bencher) {
    let db = Connection::open_in_memory().unwrap();
    let sql = c"PRAGMA user_version=1";
    b.iter(|| db.execute(sql, []).unwrap());
}

fn bench_execute_batch_one_str(b: &mut Bencher) {
    let db = Connection::open_in_memory().unwrap();
    let sql = "PRAGMA user_version=1";
    b.iter(|| db.execute_batch(sql).unwrap());
}
fn bench_execute_batch_one_cstr(b: &mut Bencher) {
    let db = Connection::open_in_memory().unwrap();
    let sql = c"PRAGMA user_version=1";
    b.iter(|| db.execute_batch(sql).unwrap());
}

fn bench_execute_batch_multi_str(b: &mut Bencher) {
    let db = Connection::open_in_memory().unwrap();
    let sql = "PRAGMA user_version=1; PRAGMA user_version=1; PRAGMA user_version=1;";
    b.iter(|| db.execute_batch(sql).unwrap());
}
fn bench_execute_batch_multi_cstr(b: &mut Bencher) {
    let db = Connection::open_in_memory().unwrap();
    let sql = c"PRAGMA user_version=1; PRAGMA user_version=1; PRAGMA user_version=1;";
    b.iter(|| db.execute_batch(sql).unwrap());
}

benchmark_group!(
    exec_benches,
    bench_execute_str,
    bench_execute_cstr,
    bench_execute_batch_one_str,
    bench_execute_batch_one_cstr,
    bench_execute_batch_multi_str,
    bench_execute_batch_multi_cstr
);
benchmark_main!(exec_benches);
