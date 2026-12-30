//! Terminal sessions and connections that stay open between operations.

mod common;

use std::time::Duration;

use common::*;
use plikret_core::Error;
use plikret_core::model::Profile;
use plikret_net::Backend;
use plikret_net::hub::Access;
use plikret_net::shell::{Input, Shell, enter};

const PROMPT: &str = "$ ";

/// Reads the output until it contains `text`.
async fn wait_for(shell: &mut Shell, text: &str) -> String {
    let mut seen = String::new();
    let work = async {
        while let Some(data) = shell.output.recv().await {
            seen.push_str(&String::from_utf8_lossy(&data));
            // The prompt after the text means that the next command can be typed.
            if seen.split_once(text).is_some_and(|(_, rest)| text == PROMPT || rest.contains(PROMPT)) {
                return true;
            }
        }
        false
    };
    let found = tokio::time::timeout(Duration::from_secs(20), work).await.unwrap_or(false);
    assert!(found, "missing {text:?} in {seen:?}");
    seen
}

/// Opens a session and waits until the shell is ready. Text typed earlier may
/// be lost, because some shells discard it while they start.
async fn session(lab: &Lab, profile: &Profile) -> Shell {
    let mut shell = lab.hub.shell(profile.id, (80, 24)).await.unwrap();
    wait_for(&mut shell, PROMPT).await;
    shell
}

fn typed(text: &str) -> Input {
    Input::Data(text.to_owned().into())
}

/// Number of accepted connections noted by the server.
fn logins(server: &SshServer) -> usize {
    std::fs::read_to_string(server.dir.path().join("log")).unwrap().matches("Accepted publickey").count()
}

async fn desk() -> (SshServer, Lab, Profile) {
    let (server, lab) = (SshServer::start(), Lab::new());
    let profile = server.profile();
    lab.add(&profile, None).await;
    (server, lab, profile)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_runs_commands_on_the_connection_of_the_files() {
    let (server, lab, profile) = desk().await;
    std::fs::create_dir(server.dir.path().join("root/it's here")).unwrap();
    lab.hub.open(Some(profile.id), Access::Read).await.unwrap().list(&server.root()).await.unwrap();
    let before = logins(&server);

    let mut shell = session(&lab, &profile).await;
    // Computed by the shell, so the echo of the command does not match.
    shell.input.send(typed("echo sum-$((40+2))\r")).unwrap();
    wait_for(&mut shell, "sum-42").await;
    shell.input.send(typed(&enter(&format!("{}/it's here", server.root())).unwrap())).unwrap();
    wait_for(&mut shell, PROMPT).await;
    shell.input.send(typed("echo \"[$(basename \"$PWD\")]\"\r")).unwrap();
    wait_for(&mut shell, "[it's here]").await;
    shell.input.send(Input::Resize((133, 41))).unwrap();
    shell.input.send(typed("echo \"<$(stty size)>\"\r")).unwrap();
    wait_for(&mut shell, "<41 133>").await;
    assert_eq!(logins(&server), before, "the session must not log in again");

    // Closing the tab of the files does not end the session.
    lab.hub.close(profile.id);
    shell.input.send(typed("echo still-$((1+1))\r")).unwrap();
    wait_for(&mut shell, "still-2").await;

    shell.input.send(typed("exit\r")).unwrap();
    let end = async { while shell.output.recv().await.is_some() {} };
    tokio::time::timeout(Duration::from_secs(20), end).await.expect("the session must end");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_output_does_not_stop_the_files() {
    let (server, lab, profile) = desk().await;
    let mut shell = session(&lab, &profile).await;
    shell.input.send(typed("head -c 3000000 /dev/zero | tr '\\0' x; echo; echo end-$((2+3))\r")).unwrap();
    wait_for(&mut shell, "end-5").await;
    lab.hub.open(Some(profile.id), Access::Read).await.unwrap().list(&server.root()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_refused_where_it_is_not_allowed() {
    let (_server, lab, mut profile) = desk().await;
    profile.read_only = true;
    lab.hub.store.save_profile(&profile).unwrap();
    assert!(matches!(lab.hub.shell(profile.id, (80, 24)).await, Err(Error::Protected(_))));

    let ftp = FtpServer::start().await;
    let other = ftp.profile();
    lab.add(&other, Some("tajne")).await;
    assert!(matches!(lab.hub.shell(other.id, (80, 24)).await, Err(Error::Unsupported(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn browsing_uses_one_connection() {
    let (server, lab, profile) = desk().await;
    let read = async || {
        lab.hub.open(Some(profile.id), Access::Read).await.unwrap().list(&server.root()).await.unwrap();
    };
    read().await;
    let before = logins(&server);
    for _ in 0..5 {
        read().await;
        lab.hub.keep_alive(std::slice::from_ref(&profile)).await;
    }
    assert_eq!(logins(&server), before);
    lab.hub.close(profile.id);
    read().await;
    assert_eq!(logins(&server), before + 1);
}
