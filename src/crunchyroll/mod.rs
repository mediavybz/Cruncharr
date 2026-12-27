//! Everything that knows how Crunchyroll works.

mod answers;
mod catalog;
mod clients;
mod device_code;
mod editions;
mod extras;
mod listing;
mod login;
pub mod numbering;
mod search;
mod seasonal;
mod session;

pub use answers::{Release, ReleaseDetails, SeasonDetail};
pub use catalog::{Catalog, TextLanguage};
pub use clients::DeviceClient;
pub use listing::{select, Episodes, Listing, Selection};
pub use search::id_from_link;
pub use session::{Account, CodeSignIn, CodeState, Profile, Session};

use crate::http::outside;

const API: &str = "beta-api.crunchyroll.com";
const SIGN_IN: &str = "sso.crunchyroll.com";
const SITE: &str = "www.crunchyroll.com";

fn address(host: &str, path: &str) -> String {
    outside(&format!("https://{host}{path}"))
}
