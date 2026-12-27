//! The app or device this program presents itself as. Crunchyroll retires versions of its own
//! apps without notice, so a newer one has to be looked up now and then.

use std::sync::LazyLock;

use regex::Regex;
use reqwest::header::USER_AGENT;
use serde::{Deserialize, Serialize};

use crate::config::{self, StreamEndpoint};
use crate::http::{outside, Http};

/// The server of the version list refuses programs that present themselves as a browser.
const PLAIN_PROGRAM: &str = "reqwest";

const CURRENT_VERSIONS: [&str; 2] = [
    "https://codeberg.org/YomuLoad/CRD/raw/branch/pages/data.json",
    "https://yomuload.codeberg.page/CRD/data.json",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceClient {
    /// The device in playback addresses, such as `tv/android_tv`.
    pub endpoint: String,
    pub authorization: String,
    pub user_agent: String,
    pub device_type: String,
    pub device_name: String,
    /// What this device is used for.
    pub video: bool,
    pub audio: bool,
    /// False if the user chose the version, which is then left alone.
    pub(super) follows_updates: bool,
}

impl DeviceClient {
    fn new(endpoint: &str, authorization: &str, user_agent: &str, device: [&str; 2]) -> Self {
        let [device_type, device_name] = device.map(String::from);
        Self {
            endpoint: endpoint.into(),
            authorization: authorization.into(),
            user_agent: user_agent.into(),
            device_type,
            device_name,
            video: true,
            audio: true,
            follows_updates: true,
        }
    }

    fn android_tv() -> Self {
        Self::new(
            "tv/android_tv",
            "Basic ZWt6OW5zb3RqbHd6MnpnOXZjZ3A6OHhmOVpyV1Fubk1fQW9sREF0MHR6YkVXYy1tZExfcXo=",
            "ANDROIDTV/3.86.0_29213 Android/16",
            ["Android TV", "Android TV"],
        )
    }

    fn android() -> Self {
        Self::new(
            "android/phone",
            "Basic ajc0dWlyemJ0c3c4Z2xqN3Zvd3M6VEN0Wnd0Q0d0eS10Q08xdmx0THhvejVhR2hnNUd5c2s=",
            "Crunchyroll/3.129.0-a Android/16 okhttp/4.12.0",
            ["OnePlus CPH2449", "CPH2449"],
        )
    }

    /// An older Android app, for when the current one is refused.
    pub(super) fn earlier_android() -> Self {
        Self {
            authorization:
                "Basic bzJhNndsamdub3FtdjloMWJ5bHI6Ujk3S3ExZm5faExZVFk0bDJxTjJIT2lDQnpfYnpBSUU="
                    .into(),
            user_agent: "Crunchyroll/3.97.0 Android/16 okhttp/4.12.0".into(),
            ..Self::android()
        }
    }

    /// The client of the crunchy-cli project, tried when all others are refused.
    pub(super) fn last_resort() -> Self {
        Self {
            authorization:
                "Basic dC1rZGdwMmg4YzNqdWI4Zm4wZnE6eWZMRGZNZnJZdktYaDRKWFMxTEVJMmNDcXUxdjVXYW4="
                    .into(),
            ..Self::android()
        }
    }

    /// The website itself. Its client has no secret and cannot be retired without breaking the
    /// website.
    pub(super) fn website(client_id: &str) -> Self {
        use base64::prelude::{Engine, BASE64_STANDARD};
        let authorization = format!("Basic {}", BASE64_STANDARD.encode(format!("{client_id}:")));
        let user_agent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
        Self {
            follows_updates: false,
            ..Self::new(
                "web/chrome",
                &authorization,
                user_agent,
                ["com.crunchyroll.static", ""],
            )
        }
    }

    /// Uses the user's own values where they gave any.
    fn with_settings(self, settings: &StreamEndpoint) -> Self {
        let or = |own: &String, usual: String| if own.is_empty() { usual } else { own.clone() };
        Self {
            endpoint: or(&settings.endpoint, self.endpoint),
            authorization: or(&settings.authorization, self.authorization),
            user_agent: or(&settings.user_agent, self.user_agent),
            device_type: or(&settings.device_type, self.device_type),
            device_name: or(&settings.device_name, self.device_name),
            video: settings.video,
            audio: settings.audio,
            follows_updates: settings.use_default,
        }
    }

    pub fn is_tv(&self) -> bool {
        self.endpoint.to_ascii_lowercase().starts_with("tv")
    }

    pub(super) fn client_id(&self) -> Option<String> {
        use base64::prelude::{Engine, BASE64_STANDARD};
        let (scheme, value) = self.authorization.split_once(' ')?;
        let decoded = BASE64_STANDARD.decode(value.trim()).ok()?;
        let decoded = String::from_utf8(decoded).ok()?;
        let (id, _secret) = decoded.split_once(':')?;
        (scheme.eq_ignore_ascii_case("basic") && !id.is_empty()).then(|| id.to_owned())
    }

    /// The fields every sign-in request needs, for one way of signing in.
    pub(super) fn form(&self, grant_type: &str, device_id: &str) -> Vec<(&'static str, String)> {
        let mut form = vec![
            ("grant_type", grant_type.to_owned()),
            ("scope", "offline_access".to_owned()),
            ("device_id", device_id.to_owned()),
            ("device_type", self.device_type.clone()),
        ];
        if !self.device_name.is_empty() {
            form.push(("device_name", self.device_name.clone()));
        }
        form
    }

    fn version(&self) -> [u32; 3] {
        static VERSION: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\w+/(\d+\.\d+\.\d+)").unwrap());
        VERSION
            .captures(&self.user_agent)
            .map_or([0; 3], |found| version(&found[1]))
    }
}

/// The two devices in use: the TV app for signing in and playback, and the phone app beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Clients {
    pub main: DeviceClient,
    pub second: DeviceClient,
    /// The TV app as Crunchyroll made it, whatever the user chose for the other two.
    usual_tv: DeviceClient,
}

#[derive(Deserialize)]
struct Current {
    #[serde(rename = "type")]
    kind: String,
    #[serde(alias = "Authorization")]
    authorization: String,
    #[serde(alias = "versionName")]
    version_name: String,
    #[serde(default)]
    version_code: String,
}

impl Clients {
    pub fn from_settings(settings: &config::Crunchyroll) -> Self {
        Self {
            main: DeviceClient::android_tv().with_settings(&settings.stream_endpoint),
            second: DeviceClient::android().with_settings(&settings.stream_endpoint_secondary),
            usual_tv: DeviceClient::android_tv(),
        }
    }

    /// The TV app, even if the user chose another device. Only a TV can sign in with a code.
    pub(super) fn tv(&self) -> DeviceClient {
        match self.main.is_tv() {
            true => self.main.clone(),
            false => self.usual_tv.clone(),
        }
    }

    /// Switches to newer versions of the apps if there are any.
    pub async fn update(&mut self, http: &Http) {
        tracing::info!("Looking for the current version of the Crunchyroll apps");
        for address in CURRENT_VERSIONS {
            let request = http
                .get(&outside(address))
                .header(USER_AGENT, PLAIN_PROGRAM);
            let found = match http.load(request).await {
                Ok(reply) => serde_json::from_str::<Vec<Current>>(&reply.text)
                    .map_err(|error| error.to_string()),
                Err(failure) => Err(failure.to_string()),
            };
            match found {
                Ok(found) => return self.use_newer(&found),
                Err(error) => tracing::warn!("{address} did not help: {error}"),
            }
        }
    }

    fn use_newer(&mut self, found: &[Current]) {
        let clients = [
            (&mut self.main, "tv"),
            (&mut self.second, "mobile"),
            (&mut self.usual_tv, "tv"),
        ];
        for (client, kind) in clients {
            let newer = found.iter().find(|current| {
                current.kind.eq_ignore_ascii_case(kind)
                    && !current.authorization.is_empty()
                    && version(&current.version_name) > client.version()
            });
            let Some(newer) = newer.filter(|_| client.follows_updates) else {
                continue;
            };
            let name = &newer.version_name;
            tracing::info!("Using version {name} of the Crunchyroll {kind} app");
            client.authorization = newer.authorization.clone();
            client.user_agent = match (kind, newer.version_code.as_str()) {
                ("tv", "") => format!("ANDROIDTV/{name} Android/16"),
                ("tv", code) => format!("ANDROIDTV/{name}_{code} Android/16"),
                _ => format!("Crunchyroll/{name} Android/16 okhttp/4.12.0"),
            };
        }
    }
}

fn version(text: &str) -> [u32; 3] {
    let mut numbers = text
        .split(['.', '-', '_'])
        .map(|part| part.parse().unwrap_or(0));
    std::array::from_fn(|_| numbers.next().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Answer, StandIn};

    fn current(kind: &str, version: &str, code: &str) -> Current {
        Current {
            kind: kind.into(),
            authorization: format!("Basic {kind}"),
            version_name: version.into(),
            version_code: code.into(),
        }
    }

    #[test]
    fn newer_versions_replace_only_what_the_user_did_not_choose() {
        let mut settings = config::Crunchyroll::default();
        settings.stream_endpoint_secondary.use_default = false;
        let mut clients = Clients::from_settings(&settings);
        let before = clients.clone();

        assert_eq!(clients.tv(), clients.main);
        clients.use_newer(&[
            current("TV", "3.75.0", "1"),
            current("mobile", "9.0.0", "1"),
        ]);
        assert_eq!(clients, before);
        clients.use_newer(&[current("tv", "3.129.0-a", "29213")]);
        assert_eq!(
            clients.main.user_agent,
            "ANDROIDTV/3.129.0-a_29213 Android/16"
        );
        assert_eq!(clients.main.authorization, "Basic tv");
        assert_eq!(clients.main.version(), [3, 129, 0]);
    }

    #[test]
    fn a_code_can_be_asked_for_as_the_current_tv_app_beside_another_device() {
        let mut settings = config::Crunchyroll::default();
        settings.stream_endpoint.use_default = false;
        settings.stream_endpoint.endpoint = "web/firefox".into();
        let mut clients = Clients::from_settings(&settings);
        let chosen = clients.main.clone();
        clients.use_newer(&[current("tv", "9.0.0", "1")]);
        assert_eq!(clients.main, chosen);
        assert_eq!(clients.tv().version(), [9, 0, 0]);
        assert!(clients.tv().is_tv());
    }

    #[tokio::test]
    async fn the_version_list_is_not_asked_for_by_a_browser() {
        let service = StandIn::new(|request| match request.header("user-agent") {
            agent if agent.contains("Mozilla") => Answer::new(403, "Go away"),
            _ => Answer::ok(r#"[{"type":"tv","version_name":"99.0.0","Authorization":"Basic a"}]"#),
        });
        let mut clients = Clients::from_settings(&config::Crunchyroll::default());
        clients.update(&service.http()).await;
        assert_eq!(clients.main.version(), [99, 0, 0]);
    }

    #[test]
    fn both_known_ways_of_writing_the_version_list_are_read() {
        for list in [
            r#"[{"type":"tv","version_name":"3.86.0","version_code":"29213","Authorization":"Basic a"}]"#,
            r#"[{"type":"tv","versionName":"3.86.0","authorization":"Basic a"}]"#,
        ] {
            let found: Vec<Current> = serde_json::from_str(list).unwrap();
            assert_eq!(found[0].version_name, "3.86.0");
        }
    }

    #[test]
    fn the_client_id_comes_from_the_authorization() {
        assert_eq!(
            DeviceClient::website("cr_web").client_id().as_deref(),
            Some("cr_web")
        );
        assert_eq!(
            DeviceClient::android_tv().client_id().as_deref(),
            Some("ekz9nsotjlwz2zg9vcgp")
        );
        let broken = DeviceClient {
            authorization: "Bearer x".into(),
            ..DeviceClient::android()
        };
        assert_eq!(broken.client_id(), None);
    }
}
