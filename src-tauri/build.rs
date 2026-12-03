use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    emit_build_time();
    tauri_build::build()
}

/// ビルドした時刻を `KAYOIJI_BUILT_AT` (UNIX 時間の秒、UTC) として埋め込む。About に出す。
/// 整形した文字列ではなく秒を埋め込むのは、表示するマシンのタイムゾーンで出すため。
fn emit_build_time() {
    // 再現可能なビルドの慣習。設定されていれば、それをビルドした時刻とする。
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    let built_at = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("the clock is after 1970")
                .as_secs()
        });
    println!("cargo:rustc-env=KAYOIJI_BUILT_AT={built_at}");
    // cargo は、監視の対象が変わらなければこのスクリプトを実行し直さない。そのままでは、ソースだけを
    // 変えたビルドに古い日時が残る。リリースビルドでは存在しないファイルを対象に足して、毎回実行させる。
    // 開発ビルドでは、毎回の再コンパイルを避けるために足さない (日時は古いことがある)。
    if std::env::var("PROFILE").is_ok_and(|profile| profile == "release") {
        println!("cargo:rerun-if-changed=rerun-on-every-release-build");
    }
}
