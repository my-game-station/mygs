//! The desktop Secret Service through `/usr/bin/secret-tool`, shared by the store accounts.
//! Secret Service is an at-rest boundary, not a sandbox against arbitrary same-UID code.
use anyhow::{Context, Result, ensure};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const LIMIT: usize = 64 * 1024;

/// The Secret Service could not be reached, is locked, or returned an unusable answer.
/// Each store adds its own user-facing message as context.
#[derive(Debug, Clone, Copy)]
pub struct Unavailable;
impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The desktop Secret Service is unavailable")
    }
}
impl std::error::Error for Unavailable {}

/// A stored secret: one line of at most 8 KiB (what secret-tool stores) without control characters.
pub fn valid_secret(value: &str) -> bool {
    !value.is_empty() && value.len() <= 8 * 1024 && !value.chars().any(char::is_control)
}

pub async fn run(args: Vec<String>, input: Option<&str>) -> Result<Vec<u8>> {
    // A pinned test home never reaches the desktop session's keyring.
    if crate::home::pinned() {
        return Err(anyhow::anyhow!("closed in a pinned test home").context(Unavailable));
    }
    let mut child = Command::new("/usr/bin/secret-tool")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context(Unavailable)?;
    let mut stdin = child.stdin.take().context(Unavailable)?;
    let stdout = child.stdout.take().context(Unavailable)?;
    let task = async {
        if let Some(secret) = input {
            stdin.write_all(secret.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
        }
        stdin.shutdown().await?;
        drop(stdin);
        let mut bytes = Vec::new();
        stdout
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(bytes.len() <= LIMIT, Unavailable);
        let status = child.wait().await?;
        if !status.success() {
            crate::log::line(
                "secret-tool",
                &format!("credential operation exited {status}"),
            );
        }
        ensure!(status.success(), Unavailable);
        Ok(bytes)
    };
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .context(Unavailable)?
}

type Output = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>>> + Send>>;
/// Runs secret-tool: `run` in the app, a fake in tests.
type Tool<'a> = &'a (dyn Fn(Vec<String>, Option<String>) -> Output + Sync);

fn real(args: Vec<String>, input: Option<String>) -> Output {
    Box::pin(async move { run(args, input.as_deref()).await })
}

fn with(verb: &str, attributes: Vec<String>) -> Vec<String> {
    let mut args = vec![verb.to_owned()];
    args.extend(attributes);
    args
}

/// The one secret of the items matching `attributes`.
pub async fn lookup(attributes: Vec<String>) -> Result<String> {
    // search without --unlock skips locked items instead of opening a background prompt.
    secret(&real(with("search", attributes), None).await?)
}

/// The secret of the item matching `attributes`, or `None` when the Secret Service
/// answered and holds no such item. An item listed without its secret (a locked keyring)
/// and every failure are `Unavailable`, never `None`.
pub async fn find(attributes: Vec<String>) -> Result<Option<String>> {
    found(&real(with("search", attributes), None).await?)
}

pub async fn store(label: &str, attributes: Vec<String>, secret: &str) -> Result<()> {
    let mut args = vec!["store".to_owned(), format!("--label={label}")];
    args.extend(attributes);
    run(args, Some(secret)).await.map(drop)
}

/// Removes every item with these attributes; fails when one stays (a locked keyring).
pub async fn clear(attributes: Vec<String>) -> Result<()> {
    clear_with(&real, &attributes).await
}

/// secret-tool fails when there is nothing to clear, as it does when it cannot clear, so it is
/// asked first whether there is an item.
async fn clear_with(tool: Tool<'_>, attributes: &[String]) -> Result<()> {
    let output = tool(with("search", attributes.to_vec()), None).await?;
    if !output.iter().all(u8::is_ascii_whitespace) {
        tool(with("clear", attributes.to_vec()), None).await?;
        let left = tool(with("search", attributes.to_vec()), None).await?;
        ensure!(left.iter().all(u8::is_ascii_whitespace), Unavailable);
    }
    Ok(())
}

fn found(output: &[u8]) -> Result<Option<String>> {
    if output.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    secret(output).map(Some)
}

fn secret(output: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(output).context(Unavailable)?;
    let secrets: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("secret = "))
        .collect();
    ensure!(secrets.len() == 1 && valid_secret(secrets[0]), Unavailable);
    Ok(secrets[0].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A keyring in memory: items keyed by their attribute list, every call recorded.
    type Items = Vec<(Vec<String>, String)>;
    #[derive(Clone, Default)]
    struct Fake {
        items: Arc<Mutex<Items>>,
        calls: Arc<Mutex<Vec<String>>>,
    }
    impl Fake {
        fn tool(&self) -> impl Fn(Vec<String>, Option<String>) -> Output + Sync + use<> {
            let fake = self.clone();
            move |args, input| {
                let fake = fake.clone();
                Box::pin(async move {
                    fake.calls.lock().unwrap().push(args.join(" "));
                    let mut items = fake.items.lock().unwrap();
                    let (verb, rest) = (args[0].as_str(), &args[1..]);
                    let attrs: Vec<String> = rest
                        .iter()
                        .filter(|a| !a.starts_with("--"))
                        .cloned()
                        .collect();
                    Ok(match verb {
                        "search" => items
                            .iter()
                            .filter(|(a, _)| *a == attrs)
                            .map(|(_, s)| format!("[/x]\nsecret = {s}\n"))
                            .collect::<String>()
                            .into_bytes(),
                        "store" => {
                            items.retain(|(a, _)| *a != attrs);
                            items.push((attrs, input.unwrap()));
                            vec![]
                        }
                        _ => {
                            items.retain(|(a, _)| *a != attrs);
                            vec![]
                        }
                    })
                })
            }
        }
    }
    fn attrs(app: &str) -> Vec<String> {
        ["app", app, "store", "fixture", "account", "a1"]
            .map(String::from)
            .to_vec()
    }

    /// The real tool exits 1 when nothing matches: that is no failure.
    #[tokio::test]
    async fn clearing_nothing_is_no_failure() {
        let fake = Fake::default();
        let (inner, items) = (fake.tool(), fake.items.clone());
        let strict = move |args: Vec<String>, input: Option<String>| -> Output {
            let there = items.lock().unwrap().iter().any(|(a, _)| *a == args[1..]);
            if args[0] == "clear" && !there {
                return Box::pin(async { Err(Unavailable.into()) });
            }
            inner(args, input)
        };
        clear_with(&strict, &attrs("mygs")).await.unwrap();
        let item = (attrs("mygs"), "token".into());
        fake.items.lock().unwrap().push(item);
        clear_with(&strict, &attrs("mygs")).await.unwrap();
        assert!(fake.items.lock().unwrap().is_empty());
        // An item that stays (a locked keyring) is one too.
        let kept = |args: Vec<String>, _: Option<String>| -> Output {
            let there = if args[0] == "search" { "[/x]\n" } else { "" };
            Box::pin(async move { Ok(there.into()) })
        };
        assert!(clear_with(&kept, &attrs("mygs")).await.is_err());
        // A Secret Service that does not answer still is one.
        let closed = |_: Vec<String>, _: Option<String>| -> Output {
            Box::pin(async { Err(Unavailable.into()) })
        };
        assert!(clear_with(&closed, &attrs("mygs")).await.is_err());
    }

    #[test]
    fn search_output_yields_exactly_one_valid_secret() {
        let one = b"[/org/freedesktop/secrets/collection/login/1]\nlabel = MyGS\nsecret = abc\nattribute.app = mygs\n";
        assert_eq!(secret(one).unwrap(), "abc");
        assert!(secret(b"").unwrap_err().is::<Unavailable>());
        assert!(secret(b"secret = a\nsecret = b\n").is_err());
        assert!(secret(b"secret = \n").is_err());
    }

    #[test]
    fn find_tells_no_item_from_a_locked_one() {
        assert_eq!(found(b"").unwrap(), None);
        assert_eq!(found(b"\n").unwrap(), None);
        assert_eq!(
            found(b"[/org/x/1]\nlabel = MyGS\nsecret = k\n").unwrap(),
            Some("k".into())
        );
        // Locked: the item is listed, its secret is not.
        let locked = b"[/org/x/1]\nlabel = MyGS\nattribute.app = mygs\n";
        assert!(found(locked).unwrap_err().is::<Unavailable>());
    }
}
