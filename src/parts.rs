//! Puts together what the server and the commands have in common.

use std::error::Error;
use std::sync::Arc;

use crate::config::ConfigStore;
use crate::crunchyroll::{Catalog, Session};
use crate::downloads::{Downloads, FetchProgram, Fetcher, MemoryBudget, NoFetcher, Workload};
use crate::encoding::Presets;
use crate::history::History;
use crate::http::Http;
use crate::notifications::Notifier;
use crate::requests::Requests;
use crate::sonarr::{Identities, Sonarr};
use crate::webhook::WebhookSender;

pub struct Parts {
    pub webhooks: WebhookSender,
    pub notifier: Arc<Notifier>,
    pub http: Arc<Http>,
    pub session: Arc<Session>,
    pub catalog: Arc<Catalog>,
    pub sonarr: Arc<Sonarr>,
    pub identities: Arc<Identities>,
    pub history: Arc<History>,
    pub requests: Arc<Requests>,
    pub presets: Arc<Presets>,
    pub workload: Arc<Workload>,
    pub downloads: Arc<Downloads>,
}

impl Parts {
    pub fn new(config: Arc<ConfigStore>) -> Result<Self, Box<dyn Error>> {
        let webhooks = WebhookSender::new()?;
        let notifier = Arc::new(Notifier::new(config.clone(), webhooks.clone()));
        let http = Arc::new(Http::new(config.clone())?);
        let session = Arc::new(Session::open(
            config.clone(),
            http.clone(),
            notifier.clone(),
        ));
        let catalog = Arc::new(Catalog::new(http.clone(), session.clone()));

        let sonarr = Arc::new(Sonarr::new(config.clone())?);
        let identities = Arc::new(Identities::new(sonarr.clone(), catalog.clone()));
        let history = Arc::new(History::new(
            config.clone(),
            sonarr.clone(),
            identities.clone(),
            catalog.clone(),
        ));
        let requests = Arc::new(Requests::new(
            config.clone(),
            sonarr.clone(),
            identities.clone(),
            catalog.clone(),
            history.clone(),
        ));

        let presets = Arc::new(Presets::open(config.dir().join("encoding-presets")));
        let workload = Arc::new(Workload::new(config.clone(), MemoryBudget::default()));
        let fetcher: Box<dyn Fetcher> = match FetchProgram::find(config.clone(), session.clone()) {
            Some(program) => Box::new(program),
            None => {
                tracing::warn!("Videos cannot be loaded: the program for it is missing");
                Box::new(NoFetcher)
            }
        };
        let downloads = Arc::new(Downloads {
            config: config.clone(),
            http: http.clone(),
            session: session.clone(),
            catalog: catalog.clone(),
            history: history.clone(),
            sonarr: sonarr.clone(),
            requests: requests.clone(),
            presets: presets.clone(),
            workload: workload.clone(),
            fetcher,
            refreshed: Default::default(),
        });
        Ok(Self {
            webhooks,
            notifier,
            http,
            session,
            catalog,
            sonarr,
            identities,
            history,
            requests,
            presets,
            workload,
            downloads,
        })
    }
}
