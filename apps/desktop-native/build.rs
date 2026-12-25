// The About build line. Source archives have no Git metadata.
use std::process::Command;

fn output(program: &str, args: &[&str]) -> Option<String> {
    let result = Command::new(program).args(args).output().ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn main() {
    for name in ["HEAD", "index"] {
        if let Some(path) = output("git", &["rev-parse", "--git-path", name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = output("git", &["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = output("git", &["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    let commit =
        output("git", &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "development".into());
    let date = output("date", &["-u", "+%b %-d, %Y"]).unwrap_or_default();
    println!("cargo:rustc-env=MYGS_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=MYGS_BUILD_DATE={date}");
}
