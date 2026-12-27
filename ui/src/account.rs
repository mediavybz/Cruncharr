//! Signing in to Crunchyroll, and the profiles of the account.

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::app::{use_app, App};
use crate::browser::{self, run};
use crate::dates::{self, Form};
use crate::dialogs::{Dialog, Frame};
use crate::http;
use crate::icons::{self, icon};
use crate::widgets::{loading, title, Artwork, IconButton};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Account {
    pub is_authenticated: bool,
    pub has_premium: bool,
    pub preferred_audio_language: String,
    username: String,
    avatar: String,
    /// The saved sign-in is kept and tried again, but does not work at the moment.
    session_error: Option<String>,
    multi_profile: Vec<Profile>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Profile {
    profile_id: String,
    profile_name: String,
    username: String,
    is_selected: bool,
    is_pin_protected: bool,
    can_switch: bool,
}

impl Account {
    /// Whether the account may load videos.
    pub fn can_download(&self) -> bool {
        self.is_authenticated && self.has_premium
    }

    fn known_name(&self) -> Option<&str> {
        Some(self.username.as_str()).filter(|name| !name.is_empty() && *name != "???")
    }

    /// The name of the account is often missing, the one of the profile never.
    pub fn short_name(&self) -> &str {
        let profile = self
            .multi_profile
            .iter()
            .find(|profile| profile.is_selected);
        profile
            .map(|profile| profile.profile_name.as_str())
            .filter(|name| !name.is_empty())
            .or(self.known_name())
            .unwrap_or("Account")
    }

    /// Crunchyroll names some pictures by their file only.
    pub fn picture(&self) -> String {
        if self.avatar.is_empty() || self.avatar.starts_with("http") {
            return self.avatar.clone();
        }
        format!(
            "https://static.crunchyroll.com/assets/avatar/170x170/{}",
            self.avatar
        )
    }
}

pub async fn load(mut app: App) {
    // Without an answer the page goes on with what it knows, and asks again later.
    if let Ok(account) = http::get_within("/api/v1/auth/status", 5_000).await {
        app.account.set(account);
    }
}

/// Also asks Crunchyroll, so a language changed on its website is used at once.
pub async fn load_anew(mut app: App) {
    if let Ok(account) = http::get("/api/v1/auth/status?refresh=true").await {
        app.account.set(account);
    }
}

#[component]
pub fn AccountPage() -> Element {
    let mut app = use_app();
    let account = app.account.read();
    let is_failing = !account.is_authenticated && account.session_error.is_some();
    let (name, state) = if account.is_authenticated {
        let state = if account.has_premium {
            "Premium"
        } else {
            "Free"
        };
        (account.known_name().unwrap_or("User"), state)
    } else if is_failing {
        (
            account.known_name().unwrap_or("Saved login"),
            "Login not refreshing - retrying",
        )
    } else {
        ("Not logged in", "Anonymous mode")
    };
    let picture = if account.is_authenticated {
        account.picture()
    } else {
        String::new()
    };
    rsx! {
        {title("Account", "Crunchyroll account details")}
        div { class: "account-container",
            div { class: "account-avatar",
                Artwork { address: picture, placeholder: icons::USER }
            }
            div { class: "account-name", "{name}" }
            div {
                class: "account-subscription",
                title: account.session_error.clone().filter(|_| is_failing),
                "{state}"
            }
            div { class: "button-row",
                if !account.is_authenticated {
                    button {
                        class: "header-btn primary",
                        onclick: move |_| app.dialog.set(Some(Dialog::SignIn)),
                        "Log in"
                    }
                }
                if account.is_authenticated || is_failing {
                    button { class: "header-btn", onclick: move |_| run(sign_out(app)), "Log out" }
                }
            }
            if account.is_authenticated && account.multi_profile.len() > 1 {
                div { class: "card account-profiles",
                    div { class: "card-title", "Profiles" }
                    div { class: "row-list",
                        for profile in &account.multi_profile {
                            ProfileRow { key: "{profile.profile_id}", profile: profile.clone() }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ProfileRow(profile: Profile) -> Element {
    let app = use_app();
    let first = profile.profile_name.chars().next();
    let initial = first.map_or("?".to_owned(), |letter| letter.to_uppercase().collect());
    let name = if profile.profile_name.is_empty() {
        "Unknown"
    } else {
        &profile.profile_name
    };
    rsx! {
        div { class: if profile.is_selected { "row-item selected" } else { "row-item" },
            div { class: "profile-initial", "{initial}" }
            div { class: "row-text",
                div { class: "row-title", "{name}" }
                div { class: "hint", "{profile.username}" }
            }
            if profile.is_selected {
                span { class: "badge badge-downloading", "Active" }
            } else {
                button {
                    class: "header-btn",
                    disabled: !profile.can_switch || profile.profile_id.is_empty(),
                    onclick: {
                        let profile = profile.clone();
                        move |_| run(switch_profile(app, profile.clone()))
                    },
                    if profile.is_pin_protected {
                        {icon(icons::LOCK)}
                    }
                    " Switch"
                }
            }
        }
    }
}

async fn switch_profile(app: App, profile: Profile) {
    let mut choice = json!({"profileId": profile.profile_id});
    if profile.is_pin_protected {
        let Some(pin) = browser::prompt("This profile is protected. Enter its PIN:") else {
            return;
        };
        if pin.trim().is_empty() {
            app.fail("PIN is required for this profile");
            return;
        }
        choice["pin"] = json!(pin.trim());
    }
    app.inform("Switching profile...");
    match http::post("/api/v1/auth/profiles/switch", choice).await {
        Ok(_) => app.succeed("Profile switched successfully"),
        Err(failure) => app.fail_because("Failed to switch profile", failure),
    }
    load(app).await;
}

async fn sign_out(app: App) {
    match http::act("/api/v1/auth/logout").await {
        Ok(_) => app.succeed("Logged out"),
        Err(failure) => app.fail_because("Logout failed", failure),
    }
    load(app).await;
}

/// A sign-in that the user confirms on Crunchyroll's website.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CodeSignIn {
    code: String,
    address: String,
    expires: String,
    state: CodeState,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
enum CodeState {
    #[default]
    Waiting,
    Done,
    Failed,
}

const BETWEEN_LOOKS: u32 = 2_000;

#[component]
pub fn SignIn() -> Element {
    let mut has_password = use_signal(|| false);
    match has_password() {
        true => rsx! { PasswordSignIn { onother: move |()| has_password.set(false) } },
        false => rsx! { WebsiteSignIn { onother: move |()| has_password.set(true) } },
    }
}

/// Gets a code from the server and waits until it was confirmed.
async fn confirmed(mut shown: Signal<Option<CodeSignIn>>) -> Result<(), String> {
    let answer = http::act("/api/v1/auth/code").await;
    let answer = answer.map_err(|failure| failure.to_string())?;
    let started: CodeSignIn = serde_json::from_value(answer).map_err(|error| error.to_string())?;
    let code = started.code.clone();
    shown.set(Some(started));
    loop {
        browser::pause(BETWEEN_LOOKS).await;
        // Without an answer, the next one may come.
        let Ok(now) = http::get::<CodeSignIn>("/api/v1/auth/code/state").await else {
            continue;
        };
        if now.code != code {
            return Err("Another code was asked for in the meantime.".into());
        }
        match now.state {
            CodeState::Waiting => {}
            CodeState::Done => return Ok(()),
            CodeState::Failed => return Err(now.error.unwrap_or_default()),
        }
    }
}

#[component]
fn WebsiteSignIn(onother: EventHandler<()>) -> Element {
    let app = use_app();
    let mut code = use_signal(|| None::<CodeSignIn>);
    let mut problem = use_signal(String::new);
    // Ends with the dialog. The server goes on waiting, so the code still works then.
    let mut start = move || {
        code.set(None);
        problem.set(String::new());
        spawn(async move {
            match confirmed(code).await {
                Ok(()) => {
                    app.succeed("Logged in successfully");
                    run(choose_profile(app));
                    app.close_dialog();
                }
                Err(reason) => problem.set(reason),
            }
        });
    };
    use_hook(start);
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| onother.call(()), "Use email and password" }
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Cancel" }
    };
    let shown = code.read();
    rsx! {
        Frame { title: "Log in to Crunchyroll", footer,
            if !problem.read().is_empty() {
                div { class: "login-code",
                    div { class: "text-error", role: "alert", "{problem}" }
                    button { class: "header-btn primary", onclick: move |_| start(), "Get a new code" }
                }
            } else if let Some(shown) = &*shown {
                div { class: "login-code",
                    div { "Enter this code on Crunchyroll's website:" }
                    div { class: "login-code-value", "{shown.code}" }
                    a {
                        class: "header-btn primary",
                        href: "{shown.address}",
                        target: "_blank",
                        rel: "noopener noreferrer",
                        "Open Crunchyroll"
                    }
                    div { class: "hint", role: "status",
                        "Waiting for you to confirm it there"
                        if let Some(end) = dates::moment(&shown.expires) {
                            ", until {dates::written(end, Form::Time)}"
                        }
                        ". Cruncharr never sees your password."
                    }
                }
            } else {
                {loading("Getting a code...")}
            }
        }
    }
}

#[component]
fn PasswordSignIn(onother: EventHandler<()>) -> Element {
    let app = use_app();
    let mut email = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut is_readable = use_signal(|| false);
    let mut problem = use_signal(String::new);
    let mut is_busy = use_signal(|| false);
    // Ends with the dialog, but a sign-in that worked is finished first.
    let sign_in = move || {
        if *is_busy.peek() {
            return;
        }
        let (name, secret) = (email.peek().trim().to_owned(), password.peek().clone());
        if name.is_empty() || secret.is_empty() {
            problem.set("Email and password are required".into());
            return;
        }
        if !is_address(&name) {
            problem.set("Please enter a valid email address".into());
            return;
        }
        problem.set(String::new());
        is_busy.set(true);
        spawn(async move {
            let request = json!({"email": name, "password": secret});
            match http::post("/api/v1/auth/login", request).await {
                Ok(_) => {
                    app.succeed("Logged in successfully");
                    run(choose_profile(app));
                    app.close_dialog();
                }
                Err(failure) => {
                    problem.set(failure.to_string());
                    is_busy.set(false);
                }
            }
        });
    };
    let on_key = move |event: KeyboardEvent| {
        let mut sign_in = sign_in;
        if event.key() == Key::Enter {
            event.prevent_default();
            sign_in();
        }
    };
    let shown = *is_readable.read();
    let footer = rsx! {
        button {
            class: "header-btn",
            disabled: *is_busy.read(),
            onclick: move |_| onother.call(()),
            "Use a code"
        }
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Cancel" }
        button {
            class: "header-btn primary",
            disabled: *is_busy.read(),
            onclick: move |_| {
                let mut sign_in = sign_in;
                sign_in();
            },
            if *is_busy.read() { "Logging in..." } else { "Log in" }
        }
    };
    rsx! {
        Frame { title: "Log in to Crunchyroll", footer,
            div { class: "form-group",
                label { class: "form-label", r#for: "login-email", "Email" }
                input {
                    r#type: "email",
                    class: "form-input",
                    id: "login-email",
                    placeholder: "your@email.com",
                    autocomplete: "username",
                    value: "{email}",
                    oninput: move |event| email.set(event.value()),
                    onkeydown: on_key,
                    onmounted: move |event| async move {
                        let _ = event.set_focus(true).await;
                    },
                }
            }
            div { class: "form-group",
                label { class: "form-label", r#for: "login-password", "Password" }
                div { class: "input-row",
                    input {
                        r#type: if shown { "text" } else { "password" },
                        class: "form-input",
                        id: "login-password",
                        placeholder: "Password",
                        autocomplete: "current-password",
                        value: "{password}",
                        oninput: move |event| password.set(event.value()),
                        onkeydown: on_key,
                    }
                    IconButton {
                        symbol: if shown { icons::EYE_OFF } else { icons::EYE },
                        title: if shown { "Hide password" } else { "Show password" },
                        onclick: move |_| is_readable.toggle(),
                    }
                }
            }
            if !problem.read().is_empty() {
                div { class: "text-error", role: "alert", "{problem}" }
            }
        }
    }
}

/// Something, an @, something, a dot, something.
fn is_address(text: &str) -> bool {
    let Some((name, host)) = text.split_once('@') else {
        return false;
    };
    let is_plain = |text: &str| !text.is_empty() && !text.contains(['@', ' ', '\t']);
    let named = host
        .rsplit_once('.')
        .is_some_and(|(host, end)| !host.is_empty() && !end.is_empty());
    is_plain(name) && is_plain(host) && named
}

/// An account with several profiles needs one before it can be used.
async fn choose_profile(app: App) {
    load(app).await;
    let profiles = app.account.peek().multi_profile.clone();
    if profiles.len() < 2 {
        return;
    }
    if let Some(active) = profiles.iter().find(|profile| profile.is_selected) {
        app.succeed(format!("Active profile: {}", active.profile_name));
    } else if let Some(first) = profiles.into_iter().find(|profile| profile.can_switch) {
        app.inform(format!("Auto-selecting profile: {}", first.profile_name));
        switch_profile(app, first).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chip_shows_the_profile_then_the_account() {
        let mut account = Account {
            username: "???".into(),
            ..Account::default()
        };
        assert_eq!(account.short_name(), "Account");
        account.username = "someone".into();
        assert_eq!(account.short_name(), "someone");
        let profile = Profile {
            profile_name: "Kids".into(),
            is_selected: true,
            ..Profile::default()
        };
        account.multi_profile = vec![Profile::default(), profile];
        assert_eq!(account.short_name(), "Kids");
    }

    #[test]
    fn addresses_are_checked_before_they_are_sent() {
        assert!(is_address("someone@example.com"));
        for text in [
            "someone",
            "@example.com",
            "some one@example.com",
            "a@b@c.d",
            "a@example",
        ] {
            assert!(!is_address(text), "{text}");
        }
    }
}
