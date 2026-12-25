//! Owner-local, read-only Cloud path inspection through the normal shared core lease.
use anyhow::{Context, Result, ensure};
use mygs_store_steam::standalone::{Runtime, cloud::CloudPlatform};
use std::path::PathBuf;
#[tokio::main]
async fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let tool = if args.first().is_some_and(|arg| arg == "--tool") {
        args.remove(0);
        ensure!(!args.is_empty(), "Missing tool application ID");
        Some(args.remove(0).parse::<u32>()?)
    } else {
        None
    };
    let archive = args.first().is_some_and(|arg| arg == "--archive");
    let capability = args.first().is_some_and(|arg| arg == "--capability");
    let mapped = args.first().is_some_and(|arg| arg == "--mapped-inspect");
    if archive || capability || mapped {
        args.remove(0);
    }
    ensure!(
        matches!(args.len(), 2 | 3),
        "Usage: inspect_cloud [--tool TOOL_ID|--archive|--capability|--mapped-inspect] APP_ID CONTENT_DIR [COMPAT_DATA_DIR]"
    );
    let app: u32 = args[0].parse()?;
    ensure!(app > 0, "Invalid application ID");
    let content = PathBuf::from(&args[1]).canonicalize()?;
    ensure!(content.is_dir(), "Content directory is unavailable");
    let prefix = args
        .get(2)
        .map(|path| PathBuf::from(path).canonicalize())
        .transpose()?;
    let root = mygs_store_steam::default_root()?;
    let account = mygs_store_steam::credentials::read_metadata(&root)?
        .context("Connect Steam in MyGS first")?;
    // Default probes never register a writable view. Explicit mapped inspection uses
    // the production archive/equality gate and protected reference; it never calls sync.
    let mut runtime = if mapped {
        Runtime::acquire_for_mapping(
            &root,
            &args[0],
            &account.steam_id,
            &mygs_store_steam::core_reference::ReferenceMapping {
                content_path: content.clone(),
                compat_data_path: prefix.clone(),
                native_roots: None,
                compat_tool: None,
                shared: Vec::new(),
            },
        )
        .await
        .context("Protected reference acquire failed")?
    } else {
        Runtime::acquire(&root, &args[0], &account.steam_id)
            .await
            .context("Unregistered acquire failed")?
    };
    let result = async {
        let binding = runtime.cloud_binding(
            app,
            content,
            if prefix.is_some() {
                CloudPlatform::Proton
            } else {
                CloudPlatform::LinuxNative
            },
            prefix,
        )?;
        if let Some(tool) = tool {
            runtime.cloud_inspect_tool(&binding, tool).await
        } else if capability {
            runtime
                .cloud_capability_evidence(&binding)
                .await
                .context("Read-only capability failed")
        } else if archive {
            runtime
                .cloud_archive(&binding)
                .await
                .context("Read-only archive failed")
        } else {
            runtime.cloud_inspect(&binding).await
        }
    }
    .await;
    ensure!(
        runtime.stop().await,
        "Cloud inspection cleanup remains unverified"
    );
    if let Err(error) = &result
        && let Some(failure) =
            error.downcast_ref::<mygs_store_steam::standalone::NativeOperationFailure>()
        && let Some(host) = failure.provider_host()
    {
        eprintln!("Cloud provider hostname: {host}");
    }
    println!("{}", serde_json::to_string_pretty(&result?)?);
    Ok(())
}
