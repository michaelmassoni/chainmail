//! Checks the risky parts against a real Google account. Reads only: it sends no mail, changes
//! no messages, and prints IDs rather than any message content.

use std::process::{Command, ExitCode, Stdio};

use chainmail_core::google::{AccessToken, GoogleClient};
use chainmail_core::imap::Imap;
use chainmail_core::keyring::{self, Kind};
use chainmail_core::smtp;

type Outcome = Result<(), Box<dyn std::error::Error>>;

const USAGE: &str = "usage:
  chainmail-probe login  <client.json>             sign in through the browser, then check
  chainmail-probe check  <client.json> <address>   check again using the saved sign-in
  chainmail-probe forget <address>                 remove the saved sign-in";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["login", file] => login(file).await,
        ["check", file, address] => check(file, address).await,
        ["forget", address] => keyring::forget(address, Kind::GoogleRefreshToken)
            .await
            .map_err(Into::into),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = result {
        eprintln!("FAILED: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn client(file: &str) -> Result<GoogleClient, Box<dyn std::error::Error>> {
    Ok(GoogleClient::from_json(&std::fs::read_to_string(file)?)?)
}

async fn login(file: &str) -> Outcome {
    let client = client(file)?;
    let signed_in = client
        .sign_in(|url| {
            println!("Opening your browser. If nothing appears, visit:\n{url}\n");
            let _ = Command::new("xdg-open")
                .arg(url)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        })
        .await?;
    println!("ok  signed in as {}", signed_in.address);
    keyring::save(
        &signed_in.address,
        Kind::GoogleRefreshToken,
        &signed_in.refresh_token,
    )
    .await?;
    check(file, &signed_in.address).await
}

async fn check(file: &str, address: &str) -> Outcome {
    let saved = keyring::load(address, Kind::GoogleRefreshToken)
        .await?
        .ok_or("no saved sign-in for that address")?;
    println!("ok  keyring: refresh token read back");
    let access = client(file)?.refresh(&saved).await?;
    println!("ok  access token renewed");
    check_imap(address, &access).await?;
    smtp::check(&smtp::gmail(address, &access.token)?).await?;
    println!("ok  SMTP sign-in (nothing sent)");
    Ok(())
}

async fn check_imap(address: &str, access: &AccessToken) -> Outcome {
    let mut imap = Imap::gmail(address, &access.token).await?;
    println!("ok  IMAP sign-in");
    for name in ["X-GM-EXT-1", "IDLE", "CONDSTORE", "MOVE", "UIDPLUS"] {
        println!("    {name}: {}", imap.has(name).await?);
    }
    println!(
        "ok  inbox: {} messages",
        imap.open("INBOX").await?.exists.unwrap_or(0)
    );
    let uids = imap.uid_search("ALL").await?;
    let newest: Vec<String> = uids.iter().rev().take(5).map(u32::to_string).collect();
    if !newest.is_empty() {
        let mut found = Vec::new();
        imap.uid_fetch(&newest.join(","), "(UID X-GM-THRID)", |m| found.push(m))
            .await?;
        let threaded = found.iter().filter(|m| m.gmail_thread.is_some()).count();
        println!("ok  thread IDs on {threaded} of {} messages", found.len());
        if threaded != found.len() {
            return Err("some messages had no thread ID".into());
        }
    }
    imap.logout().await?;
    Ok(())
}
