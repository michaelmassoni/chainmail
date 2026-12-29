//! "Sign in with Google": OAuth for desktop apps, with PKCE and a one-shot local listener.
//! <https://developers.google.com/identity/protocols/oauth2/native-app>

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::{Error, Result, Secret, tls};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const MAIL_SCOPE: &str = "https://mail.google.com/";
/// `openid email` only tells us which address signed in, so nobody has to type it.
const SCOPES: &str = "openid email https://mail.google.com/";
const SIGN_IN_LIMIT: Duration = Duration::from_secs(300);

/// The OAuth client from the JSON file downloaded from Google Cloud.
#[derive(Clone, Debug)]
pub struct GoogleClient {
    id: String,
    secret: Option<Secret>,
    token_url: String,
}

#[derive(Clone, Debug)]
pub struct AccessToken {
    pub token: Secret,
    pub expires: Instant,
}

#[derive(Clone, Debug)]
pub struct SignIn {
    pub address: String,
    pub refresh_token: Secret,
    pub access: AccessToken,
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    id_token: Option<String>,
    #[serde(default)]
    scope: String,
}

#[derive(Deserialize)]
struct TokenError {
    error: String,
}

impl GoogleClient {
    pub fn from_json(json: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct File {
            installed: Option<Installed>,
        }
        #[derive(Deserialize)]
        struct Installed {
            client_id: String,
            client_secret: Option<String>,
        }
        let file: File =
            serde_json::from_str(json).map_err(|e| Error::BadClientFile(e.to_string()))?;
        let installed = file.installed.ok_or_else(|| {
            Error::BadClientFile("create the client with type \"Desktop app\"".into())
        })?;
        Ok(Self {
            id: installed.client_id,
            secret: installed.client_secret.map(Secret::new),
            // Deliberately not read from the file, which could name any server.
            token_url: TOKEN_URL.into(),
        })
    }

    /// Runs the whole sign-in. `open` is given the address to show in the user's browser.
    pub async fn sign_in(&self, open: impl FnOnce(&str)) -> Result<SignIn> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let redirect = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
        let (verifier, state) = (random(), random());
        open(self.auth_url(&redirect, &verifier, &state).as_str());

        let code = tokio::time::timeout(SIGN_IN_LIMIT, wait_for_code(&listener, &state))
            .await
            .map_err(|_| Error::SignInTimedOut)??;
        drop(listener);

        let reply = self
            .request_token(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("code_verifier", &verifier),
                ("redirect_uri", &redirect),
            ])
            .await?;
        // Google lets people untick individual permissions.
        if !reply.scope.split(' ').any(|s| s == MAIL_SCOPE) {
            return Err(Error::MailScopeMissing);
        }
        let address = reply
            .id_token
            .as_deref()
            .and_then(address_from)
            .ok_or_else(|| Error::Google("no email address in the reply".into()))?;
        let refresh_token = reply
            .refresh_token
            .clone()
            .map(Secret::new)
            .ok_or_else(|| Error::Google("no refresh token in the reply".into()))?;
        Ok(SignIn {
            address,
            refresh_token,
            access: reply.access(),
        })
    }

    /// Swaps the saved refresh token for a short-lived access token.
    pub async fn refresh(&self, refresh_token: &Secret) -> Result<AccessToken> {
        let reply = self
            .request_token(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token.expose()),
            ])
            .await?;
        Ok(reply.access())
    }

    fn auth_url(&self, redirect: &str, verifier: &str, state: &str) -> Url {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        Url::parse_with_params(
            AUTH_URL,
            [
                ("client_id", self.id.as_str()),
                ("redirect_uri", redirect),
                ("response_type", "code"),
                ("scope", SCOPES),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("state", state),
            ],
        )
        .expect("constant URL")
    }

    async fn request_token(&self, fields: &[(&str, &str)]) -> Result<TokenReply> {
        tls::init();
        let mut form = vec![("client_id", self.id.as_str())];
        if let Some(secret) = &self.secret {
            form.push(("client_secret", secret.expose()));
        }
        form.extend_from_slice(fields);
        let reply = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(&self.token_url)
            .form(&form)
            .send()
            .await?;
        let status = reply.status();
        if status.is_success() {
            return Ok(reply.json().await?);
        }
        // Only the short error code is kept: the rest of the body could hold private details.
        match reply.json::<TokenError>().await {
            Ok(e) if e.error == "invalid_grant" => Err(Error::SignInExpired),
            Ok(e) => Err(Error::Google(e.error)),
            Err(_) => Err(Error::Google(status.to_string())),
        }
    }
}

impl TokenReply {
    fn access(&self) -> AccessToken {
        // Renew a minute early so a token can't run out mid-request.
        let life = Duration::from_secs(self.expires_in.saturating_sub(60));
        AccessToken {
            token: Secret::new(self.access_token.clone()),
            expires: Instant::now() + life,
        }
    }
}

/// 256 random bits, safe to put in a URL.
fn random() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system random number generator");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Reads the address from an ID token. Its signature needn't be checked, because it came
/// straight from Google over TLS.
fn address_from(id_token: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Claims {
        email: String,
    }
    let payload = URL_SAFE_NO_PAD.decode(id_token.split('.').nth(1)?).ok()?;
    Some(serde_json::from_slice::<Claims>(&payload).ok()?.email)
}

/// Answers local requests until the browser comes back from Google with our `state`.
/// Anything else (a favicon, another program poking the port) is turned away.
async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let request =
            tokio::time::timeout(Duration::from_secs(5), read_request_line(&mut stream)).await;
        let Ok(Ok(target)) = request else { continue };
        match parse_callback(&target, state) {
            Some(Ok(code)) => {
                respond(&mut stream, "200 OK", "Signed in. You can close this tab.").await;
                return Ok(code);
            }
            Some(Err(why)) => {
                respond(&mut stream, "200 OK", "Sign-in was cancelled.").await;
                return Err(Error::SignInRefused(why));
            }
            None => respond(&mut stream, "404 Not Found", "Nothing here.").await,
        }
    }
}

/// `None` if this isn't our callback, otherwise the code or Google's reason for refusing.
fn parse_callback(target: &str, state: &str) -> Option<Result<String, String>> {
    let url = Url::parse("http://127.0.0.1").ok()?.join(target).ok()?;
    let get = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    if get("state")? != state {
        return None;
    }
    match (get("code"), get("error")) {
        (_, Some(error)) => Some(Err(error)),
        (Some(code), None) => Some(Ok(code)),
        (None, None) => None,
    }
}

async fn read_request_line(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 2048];
    // Read all the headers, so closing the socket doesn't reset the browser's connection.
    while !data.windows(4).any(|w| w == b"\r\n\r\n") && data.len() < 32 * 1024 {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8_lossy(&data);
    let mut words = text.lines().next().unwrap_or_default().split(' ');
    match (words.next(), words.next()) {
        (Some("GET"), Some(target)) => Ok(target.to_owned()),
        _ => Err(std::io::ErrorKind::InvalidData.into()),
    }
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><meta name=color-scheme content=\"light dark\">\
         <title>Chainmail</title><body style=\"font:18px sans-serif;text-align:center;margin-top:20vh\">{message}"
    );
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    // The sign-in has already succeeded or failed; a closed tab doesn't change that.
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = r#"{"installed":{"client_id":"id-1","client_secret":"s","token_uri":"https://evil.example/token"}}"#;

    /// A one-request stand-in for Google's token server. Returns its URL and the body it was sent.
    async fn token_server(
        status: &'static str,
        body: String,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                data.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&data).to_lowercase();
                if let Some((head, sent)) = text.split_once("\r\n\r\n") {
                    let want: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .unwrap()
                        .parse()
                        .unwrap();
                    if sent.len() >= want {
                        break;
                    }
                }
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            let text = String::from_utf8(data).unwrap();
            text.split_once("\r\n\r\n").unwrap().1.to_owned()
        });
        (url, task)
    }

    async fn get(url: &str) -> String {
        let url = Url::parse(url).unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", url.port().unwrap()))
            .await
            .unwrap();
        let target = &url[url::Position::BeforePath..];
        s.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).await.unwrap();
        reply
    }

    /// Signs in with a pretend browser that first returns with a forged `state`.
    async fn sign_in(scope: &str) -> (Result<SignIn>, String, Url) {
        let id = URL_SAFE_NO_PAD.encode(r#"{"email":"ann@example.com"}"#);
        let body = format!(
            r#"{{"access_token":"at","expires_in":3600,"refresh_token":"rt","id_token":"h.{id}.s","scope":"{scope}"}}"#
        );
        let (url, server) = token_server("200 OK", body).await;
        let mut client = GoogleClient::from_json(CLIENT).unwrap();
        client.token_url = url;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let result = client
            .sign_in(move |u| {
                let auth = Url::parse(u).unwrap();
                tokio::spawn(async move {
                    let q = |k: &str| {
                        auth.query_pairs()
                            .find(|(a, _)| a == k)
                            .unwrap()
                            .1
                            .into_owned()
                    };
                    let back = q("redirect_uri");
                    let forged = get(&format!("{back}/?state=forged&code=bad")).await;
                    assert!(forged.starts_with("HTTP/1.1 404"));
                    assert!(get(&format!("{back}/favicon.ico")).await.contains("404"));
                    get(&format!("{back}/?state={}&code=good", q("state"))).await;
                    tx.send(auth).unwrap();
                });
            })
            .await;
        (result, server.await.unwrap(), rx.await.unwrap())
    }

    #[tokio::test]
    async fn full_sign_in_ignores_forged_callbacks() {
        let (result, sent, auth) = sign_in("openid https://mail.google.com/").await;
        let signed_in = result.unwrap();
        assert_eq!(signed_in.address, "ann@example.com");
        assert_eq!(signed_in.refresh_token.expose(), "rt");
        assert!(sent.contains("code=good"));

        let sent: Vec<_> = url::form_urlencoded::parse(sent.as_bytes()).collect();
        let verifier = &sent.iter().find(|(k, _)| k == "code_verifier").unwrap().1;
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let challenge = auth
            .query_pairs()
            .find(|(k, _)| k == "code_challenge")
            .unwrap()
            .1;
        assert_eq!(challenge, expected);
    }

    #[tokio::test]
    async fn unticked_mail_permission_is_caught() {
        let (result, _, _) = sign_in("openid").await;
        assert!(matches!(result, Err(Error::MailScopeMissing)));
    }

    #[tokio::test]
    async fn revoked_token_asks_for_a_new_sign_in() {
        let (url, _task) =
            token_server("400 Bad Request", r#"{"error":"invalid_grant"}"#.into()).await;
        let mut client = GoogleClient::from_json(CLIENT).unwrap();
        client.token_url = url;
        let result = client.refresh(&Secret::new("old")).await;
        assert!(matches!(result, Err(Error::SignInExpired)));
    }

    #[test]
    fn callback_reports_a_refusal() {
        let refused = parse_callback("/?state=s&error=access_denied", "s");
        assert_eq!(refused, Some(Err("access_denied".into())));
        assert_eq!(parse_callback("/?code=x", "s"), None);
    }

    #[test]
    fn client_file_must_be_a_desktop_client_and_cannot_redirect_tokens() {
        assert!(GoogleClient::from_json(r#"{"web":{"client_id":"x"}}"#).is_err());
        assert_eq!(
            GoogleClient::from_json(CLIENT).unwrap().token_url,
            TOKEN_URL
        );
    }
}
