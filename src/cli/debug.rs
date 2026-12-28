use anyhow::Result;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::server;

pub async fn run_debug_command(
    command: &str,
    arg: &str,
    session_id: Option<String>,
    socket_path: Option<String>,
    _wait: bool,
) -> Result<()> {
    match command {
        // Its help is the server's own, so without one the setup is what helps.
        "help"
            if arg.is_empty()
                && socket_path.is_none()
                && !crate::transport::is_socket_path(&server::debug_socket_path()) =>
        {
            println!("horon debug <command> [arg] talks to the debug socket of a running server.");
            println!(
                "Set `debug_socket = true` under [display] in config.toml and restart the server, or run `horon debug start`."
            );
            println!(
                "`horon debug list` shows the running servers. With a debug socket up, `horon debug help` lists its commands."
            );
            return Ok(());
        }
        "list" => return debug_list_servers().await,
        "start" => return debug_start_server(arg, socket_path).await,
        _ => {}
    }

    let debug_socket = if let Some(ref path) = socket_path {
        let main_path = std::path::PathBuf::from(path);
        let filename = main_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("horon-agent.sock");
        let debug_filename = filename.replace(".sock", "-debug.sock");
        main_path.with_file_name(debug_filename)
    } else {
        server::debug_socket_path()
    };

    if !crate::transport::is_socket_path(&debug_socket) {
        eprintln!("Debug socket not found at {:?}", debug_socket);
        eprintln!("\nMake sure:");
        eprintln!("  1. A horon-agent server is running (horon-agent or horon-agent serve)");
        let config = crate::storage::home_file("config.toml");
        eprintln!("  2. debug_socket is enabled in {config}");
        eprintln!("     [display]");
        eprintln!("     debug_socket = true");
        eprintln!("\nOr use 'horon-agent debug start' to start a server.");
        eprintln!("Use 'horon-agent debug list' to see running servers.");
        anyhow::bail!("Debug socket not available");
    }

    let stream = server::connect_socket(&debug_socket).await?;
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    let debug_cmd = if arg.is_empty() {
        command.to_string()
    } else {
        format!("{}:{}", command, arg)
    };

    let request = serde_json::json!({
        "type": "debug_command",
        "id": 1,
        "command": debug_cmd,
        "session_id": session_id,
    });

    let mut json = serde_json::to_string(&request)?;
    json.push('\n');
    writer.write_all(json.as_bytes()).await?;

    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        anyhow::bail!("Server disconnected before sending response");
    }

    let response: serde_json::Value = serde_json::from_str(&line)?;

    match response.get("type").and_then(|v| v.as_str()) {
        Some("debug_response") => {
            let ok = response.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let output = response.get("output").and_then(|v| v.as_str()).unwrap_or("");

            if ok {
                println!("{}", output);
            } else {
                eprintln!("Error: {}", output);
                crate::logging::exit(1);
            }
        }
        Some("error") => {
            let message = response
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown error");
            eprintln!("Error: {}", message);
            crate::logging::exit(1);
        }
        _ => {
            println!("{}", serde_json::to_string_pretty(&response)?);
        }
    }

    Ok(())
}

async fn debug_list_servers() -> Result<()> {
    let mut servers = Vec::new();

    let runtime_dir = crate::storage::runtime_dir();
    let mut scan_dirs = vec![runtime_dir.clone()];
    let temp_dir = std::env::temp_dir();
    if temp_dir != runtime_dir {
        scan_dirs.push(temp_dir);
    }

    for dir in scan_dirs {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && name.starts_with("horon-agent")
                    && name.ends_with(".sock")
                    && !name.contains("-debug")
                {
                    servers.push(path);
                }
            }
        }
    }

    if servers.is_empty() {
        println!("No running horon-agent servers found.");
        println!("\nStart one with: horon-agent debug start");
        return Ok(());
    }

    println!("Running horon-agent servers:\n");

    for socket_path in servers {
        let debug_socket = {
            let filename = socket_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("horon-agent.sock");
            let debug_filename = filename.replace(".sock", "-debug.sock");
            socket_path.with_file_name(debug_filename)
        };

        let alive = crate::transport::Stream::connect(&socket_path).await.is_ok();

        let debug_enabled = if crate::transport::is_socket_path(&debug_socket) {
            crate::transport::Stream::connect(&debug_socket).await.is_ok()
        } else {
            false
        };

        let debug_info = if debug_enabled {
            get_server_info(&debug_socket)
                .await
                .unwrap_or_else(|_| "debug: not answering".to_string())
        } else {
            "debug: disabled".to_string()
        };

        let status = if alive {
            format!("✓ running, {debug_info}")
        } else {
            "✗ not responding (stale socket?)".to_string()
        };

        println!("  {} ({})", socket_path.display(), status);
    }

    println!("\nUse -s/--socket to target a specific server:");
    println!("  horon-agent debug -s /path/to/socket.sock sessions");

    Ok(())
}

async fn get_server_info(debug_socket: &std::path::Path) -> Result<String> {
    use crate::transport::Stream;

    let stream = Stream::connect(debug_socket).await?;
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    let request = serde_json::json!({
        "type": "debug_command",
        "id": 1,
        "command": "sessions",
    });
    let mut json = serde_json::to_string(&request)?;
    json.push('\n');
    writer.write_all(json.as_bytes()).await?;

    let mut line = String::new();
    let n = tokio::time::timeout(std::time::Duration::from_secs(2), reader.read_line(&mut line)).await??;
    if n == 0 {
        anyhow::bail!("the debug socket closed without an answer");
    }

    let response: serde_json::Value = serde_json::from_str(&line)?;
    // The socket can be up while the server refuses debug commands on it.
    if response.get("type").and_then(|v| v.as_str()) == Some("error") {
        return Ok("debug: disabled".to_string());
    }
    if let Some(output) = response.get("output").and_then(|v| v.as_str())
        && let Ok(sessions) = serde_json::from_str::<Vec<String>>(output)
    {
        return Ok(format!("debug: enabled, sessions: {}", sessions.len()));
    }

    Ok("debug: enabled".to_string())
}

async fn debug_start_server(arg: &str, socket_path: Option<String>) -> Result<()> {
    let socket = socket_path.unwrap_or_else(|| {
        if !arg.is_empty() {
            arg.to_string()
        } else {
            server::socket_path().to_string_lossy().to_string()
        }
    });

    let socket_pathbuf = std::path::PathBuf::from(&socket);

    if crate::transport::is_socket_path(&socket_pathbuf)
        && crate::transport::Stream::connect(&socket_pathbuf).await.is_ok()
    {
        eprintln!("Server already running at {}", socket);
        eprintln!("Use 'horon-agent debug list' to see all servers.");
        return Ok(());
    }

    let debug_socket = {
        let filename = socket_pathbuf
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("horon-agent.sock");
        let debug_filename = filename.replace(".sock", "-debug.sock");
        socket_pathbuf.with_file_name(debug_filename)
    };
    let _ = std::fs::remove_file(&debug_socket);

    eprintln!("Starting horon-agent server...");

    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("serve");

    if socket != server::socket_path().to_string_lossy() {
        cmd.arg("--socket").arg(&socket);
    }

    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;

    let start = std::time::Instant::now();
    loop {
        if start.elapsed() > std::time::Duration::from_secs(10) {
            anyhow::bail!("Server failed to start within 10 seconds");
        }
        if crate::transport::is_socket_path(&socket_pathbuf)
            && crate::transport::Stream::connect(&socket_pathbuf).await.is_ok()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    eprintln!("✓ Server started at {}", socket);

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    if crate::transport::is_socket_path(&debug_socket) {
        eprintln!("✓ Debug socket at {}", debug_socket.display());
    } else {
        let config = crate::storage::home_file("config.toml");
        eprintln!("⚠ Debug socket not enabled. Add to {config}:");
        eprintln!("  [display]");
        eprintln!("  debug_socket = true");
    }

    Ok(())
}
