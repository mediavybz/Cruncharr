use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::*;
use crate::downloads::{MemoryBudget, Step, Work};
use crate::webhook::WebhookSender;

const GIB: u64 = 1 << 30;

fn episode(id: &str) -> Episode {
    Episode {
        id: id.into(),
        title: id.into(),
        ..Episode::default()
    }
}

/// Every episode downloads and is processed for as long as the test wants.
#[derive(Default)]
struct Staged {
    started: Mutex<Vec<String>>,
    downloaded: watch::Sender<HashSet<String>>,
    processed: watch::Sender<HashSet<String>>,
    failure: Mutex<Option<Failed>>,
    missing: Mutex<Option<String>>,
}

impl Staged {
    fn has_started(&self, id: &str) -> bool {
        self.started.lock().unwrap().iter().any(|other| other == id)
    }

    fn finish_download(&self, id: &str) {
        self.downloaded.send_modify(|ids| _ = ids.insert(id.into()));
    }

    fn finish(&self, id: &str) {
        self.finish_download(id);
        self.processed.send_modify(|ids| _ = ids.insert(id.into()));
    }

    fn fail_with(&self, failure: Failed) {
        *self.failure.lock().unwrap() = Some(failure);
    }
}

impl Downloader for Staged {
    fn download(self: Arc<Self>, episode: Episode, report: Report) -> Work {
        Box::pin(async move {
            self.started.lock().unwrap().push(episode.id.clone());
            if let Some(failure) = self.failure.lock().unwrap().clone() {
                return Err(failure);
            }
            let wait_for = async |gate: &watch::Sender<HashSet<String>>| {
                let mut gate = gate.subscribe();
                let _ = gate.wait_for(|ids| ids.contains(&episode.id)).await;
            };
            wait_for(&self.downloaded).await;
            report.downloaded();
            report.step(Step {
                percent: 90.0,
                doing: "Encoding...".into(),
                ..Step::default()
            });
            wait_for(&self.processed).await;
            Ok(Finished {
                episode,
                path: Some("/downloads/file.mkv".into()),
                missing: self.missing.lock().unwrap().clone(),
                is_old: false,
            })
        })
    }
}

struct Setup {
    dir: tempfile::TempDir,
    config: Arc<ConfigStore>,
    downloads: Arc<Staged>,
    memory_in_use: Arc<AtomicU64>,
}

impl Setup {
    fn new(change: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(ConfigStore::open(dir.path().join("cruncharr.yaml")));
        config
            .update(|config| {
                let path = dir.path().join("queue.json");
                config.queue.queue_file_path = path.to_string_lossy().into();
                config.queue.auto_download = true;
                config.queue.simultaneous_processing_jobs = 2;
                config.download.simultaneous_downloads = 1;
                change(config);
                Ok(())
            })
            .unwrap();
        Self {
            dir,
            config,
            downloads: Arc::default(),
            memory_in_use: Arc::default(),
        }
    }

    /// A queue that has read the saved one but does not start anything on its own.
    fn open(&self) -> Arc<Queue> {
        let used = self.memory_in_use.clone();
        let in_use = move |_: &std::path::Path| used.load(Ordering::Relaxed);
        let memory = MemoryBudget::new(|_| true, in_use, 64 * GIB);
        let webhooks = WebhookSender::new().unwrap();
        Arc::new(Queue::open(
            self.config.clone(),
            self.downloads.clone(),
            Arc::new(Notifier::new(self.config.clone(), webhooks)),
            Arc::new(Workload::new(self.config.clone(), memory)),
        ))
    }

    fn start(&self) -> Arc<Queue> {
        let queue = self.open();
        tokio::spawn(queue.clone().run());
        queue
    }

    fn saved(&self) -> serde_json::Value {
        let content = std::fs::read(self.dir.path().join("queue.json")).unwrap();
        serde_json::from_slice(&content).unwrap()
    }
}

fn progress(queue: &Queue, id: &str) -> Progress {
    let items = queue.view().items;
    let item = items.into_iter().find(|item| item.id == id);
    item.expect("the item is in the queue").progress
}

fn ids(queue: &Queue) -> Vec<String> {
    let items = queue.view().items.into_iter();
    items.map(|item| item.episode.id).collect()
}

async fn eventually(what: &str, is_true: impl Fn() -> bool) {
    for _ in 0..500 {
        if is_true() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

/// Long enough for something that must not happen.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

fn with_state(id: &str, episode_id: &str, state: State) -> Item {
    Item {
        id: id.into(),
        episode: episode(episode_id),
        progress: Progress::is(state, ""),
        added_at: Utc::now(),
    }
}

#[tokio::test]
async fn the_next_download_starts_while_the_last_one_is_processed() {
    let setup = Setup::new(|_| ());
    let (queue, downloads) = (setup.start(), &setup.downloads);
    let first = queue.add(episode("E1")).item.id;
    queue.add(episode("E2"));
    eventually("E1 starts", || downloads.has_started("E1")).await;
    a_moment().await;
    assert!(!downloads.has_started("E2"));

    downloads.finish_download("E1");
    eventually("E2 starts", || downloads.has_started("E2")).await;
    assert_eq!(progress(&queue, &first).state, State::Processing);
    assert_eq!(progress(&queue, &first).doing, "Encoding...");
    assert_eq!(queue.view().active_downloads, 2);
    assert!(!queue.start(&first), "it runs already");

    downloads.finish("E1");
    downloads.finish("E2");
    eventually("all end", || queue.view().active_downloads == 0).await;
    assert_eq!(progress(&queue, &first).state, State::Done);
}

#[tokio::test]
async fn an_incomplete_download_says_what_is_missing() {
    let setup = Setup::new(|config| config.remove_finished_download = true);
    let (queue, downloads) = (setup.start(), &setup.downloads);
    downloads.finish("E1");
    queue.add(episode("E1"));
    eventually("a complete one leaves", || ids(&queue).is_empty()).await;

    *downloads.missing.lock().unwrap() = Some("German audio".into());
    downloads.finish("E2");
    let id = queue.add(episode("E2")).item.id;
    let is_done = || progress(&queue, &id).state == State::Done;
    eventually("E2 ends", is_done).await;
    a_moment().await;
    assert_eq!(
        progress(&queue, &id).doing,
        "Complete, but without German audio"
    );
}

#[tokio::test]
async fn finished_downloads_do_not_pile_up() {
    // One is processed and one is ready. More would only fill the disk.
    let jobs = Setup::new(|config| config.queue.simultaneous_processing_jobs = 1);
    // An encoder is far slower than a muxer, so its limit counts.
    let encoders = Setup::new(|config| {
        config.download.simultaneous_downloads = 2;
        config.queue.max_simultaneous_transcodes = 1;
        config.download.encode_enabled = true;
        config.download.encoding_preset = Some("AV1".into());
    });
    for setup in [jobs, encoders] {
        let (queue, downloads) = (setup.start(), &setup.downloads);
        for id in ["E1", "E2", "E3"] {
            queue.add(episode(id));
        }
        for id in ["E1", "E2"] {
            eventually("it starts", || downloads.has_started(id)).await;
            downloads.finish_download(id);
        }
        a_moment().await;
        assert!(!downloads.has_started("E3"));
        downloads.finish("E1");
        eventually("E3 starts", || downloads.has_started("E3")).await;
    }
}

#[tokio::test]
async fn a_download_waits_for_memory_and_says_so() {
    let setup = Setup::new(|config| {
        config.download.simultaneous_downloads = 2;
        config.download.use_temp_folder = true;
        config.download.temp_memory_limit_gb = 10.0;
    });
    setup.memory_in_use.store(8 * GIB, Ordering::Relaxed);
    let (queue, downloads) = (setup.start(), &setup.downloads);
    // Waiting could not free any memory for the first one.
    queue.add(episode("E1"));
    eventually("E1 starts", || downloads.has_started("E1")).await;
    let second = queue.add(episode("E2")).item.id;
    let reason = "Waiting for RAM: next episode needs 3.0 GB; 11.0 of 10.0 GB in use or \
                  kept for running downloads";
    eventually("E2 waits", || progress(&queue, &second).doing == reason).await;
    assert!(!downloads.has_started("E2"));

    setup.memory_in_use.store(GIB, Ordering::Relaxed);
    downloads.finish_download("E1");
    eventually("E2 starts", || downloads.has_started("E2")).await;
}

#[tokio::test]
async fn downloads_that_have_just_started_count_as_memory() {
    let setup = Setup::new(|config| {
        config.download.simultaneous_downloads = 3;
        config.download.use_temp_folder = true;
        config.download.temp_memory_limit_gb = 7.0;
    });
    let (queue, downloads) = (setup.open(), &setup.downloads);
    for name in ["E1", "E2", "E3"] {
        queue.add(episode(name));
    }
    tokio::spawn(queue.clone().run());
    eventually("E2 starts", || downloads.has_started("E2")).await;
    // Each start makes the queue look again.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!downloads.has_started("E3"));
    downloads.finish("E1");
    eventually("E3 starts", || downloads.has_started("E3")).await;
}

#[tokio::test]
async fn episodes_start_in_the_order_they_were_added() {
    let setup = Setup::new(|_| ());
    let names: Vec<_> = (1..=40).map(|number| format!("E{number:02}")).collect();
    let queue = setup.open();
    for name in &names {
        queue.add(episode(name));
        setup.downloads.finish(name);
    }
    assert_eq!(ids(&queue), names);
    tokio::spawn(queue.clone().run());
    let started = || setup.downloads.started.lock().unwrap().clone();
    eventually("all start", || started().len() == names.len()).await;
    assert_eq!(started(), names);
}

#[tokio::test]
async fn an_episode_can_be_put_before_the_others_that_wait() {
    let setup = Setup::new(|config| config.download.simultaneous_downloads = 1);
    let queue = setup.start();
    let added: Vec<_> = ["E1", "E2", "E3", "E4"]
        .map(|name| queue.add(episode(name)).item.id)
        .into();
    eventually("E1 starts", || setup.downloads.has_started("E1")).await;
    assert!(queue.put_first(&added[3]));
    assert_eq!(ids(&queue), ["E1", "E4", "E2", "E3"]);
    assert!(queue.put_first(&added[2]));
    assert_eq!(ids(&queue), ["E1", "E3", "E4", "E2"]);
    assert!(!queue.put_first("unknown"));
    assert_eq!(ids(&setup.open()), ["E1", "E3", "E4", "E2"], "it is saved");
    setup.downloads.finish("E1");
    eventually("E3 starts", || setup.downloads.has_started("E3")).await;
}

#[tokio::test]
async fn finished_downloads_can_be_taken_off_the_list() {
    let setup = Setup::new(|config| config.queue.auto_download = false);
    let queue = setup.open();
    queue.replace(vec![
        with_state("1", "E1", State::Done),
        with_state("2", "E2", State::Error),
        with_state("3", "E3", State::Queued),
    ]);
    queue.clear_finished();
    assert_eq!(ids(&queue), ["E2", "E3"]);
}

#[tokio::test]
async fn an_episode_is_in_the_queue_only_once() {
    let setup = Setup::new(|config| config.queue.auto_download = false);
    let queue = setup.open();
    let first = queue.add(episode("E1"));
    let second = queue.add(episode("E1"));
    assert!(first.is_new && !second.is_new);
    assert_eq!(first.item, second.item);
    assert_eq!(ids(&queue), ["E1"]);

    for state in [State::Downloading, State::Processing, State::Paused] {
        queue.replace(vec![with_state("row", "E1", state)]);
        assert!(!queue.add(episode("E1")).is_new, "{state:?}");
        assert_eq!(progress(&queue, "row").state, state);
    }
    for state in [State::Done, State::Error, State::Cancelled] {
        queue.replace(vec![
            with_state("row", "E1", state),
            with_state("other", "E2", State::Queued),
        ]);
        let again = queue.add(Episode {
            title: "Again".into(),
            ..episode("E1")
        });
        assert!(again.is_new, "{state:?}");
        assert_eq!(again.item.id, "row", "the page keeps its line");
        assert_eq!(again.item.episode.title, "Again");
        assert_eq!(ids(&queue), ["E2", "E1"]);
    }

    assert!(queue.remove("row"));
    assert!(!queue.remove("row"));
    assert_ne!(queue.add(episode("E1")).item.id, "row");
}

#[tokio::test]
async fn a_paused_download_stops_and_waits_for_the_user() {
    let setup = Setup::new(|_| ());
    let (queue, downloads) = (setup.start(), &setup.downloads);
    let id = queue.add(episode("E1")).item.id;
    eventually("E1 starts", || downloads.has_started("E1")).await;
    assert!(queue.pause(&id));
    eventually("E1 stops", || queue.view().active_downloads == 0).await;
    downloads.finish("E1");
    a_moment().await;
    assert_eq!(progress(&queue, &id).state, State::Paused);
    assert_eq!(downloads.started.lock().unwrap().len(), 1);

    assert!(queue.resume(&id));
    eventually("E1 ends", || progress(&queue, &id).state == State::Done).await;
    assert!(!queue.pause("unknown"));
}

#[tokio::test]
async fn a_download_can_be_paused_during_the_wait_before_it() {
    let setup = Setup::new(|config| config.download.download_delay_seconds = 1);
    let queue = setup.start();
    let id = queue.add(episode("E1")).item.id;
    eventually("its turn comes", || queue.view().active_downloads == 1).await;
    queue.pause(&id);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!setup.downloads.has_started("E1"));
    assert_eq!(progress(&queue, &id).state, State::Paused);
}

#[tokio::test]
async fn removed_and_replaced_downloads_stop() {
    let setup = Setup::new(|_| ());
    let (queue, downloads) = (setup.start(), &setup.downloads);
    let id = queue.add(episode("E1")).item.id;
    eventually("E1 starts", || downloads.has_started("E1")).await;
    queue.remove(&id);
    queue.add(episode("E2"));
    eventually("E2 starts", || downloads.has_started("E2")).await;
    queue.replace(vec![with_state("new", "E3", State::Queued)]);
    eventually("E3 starts", || downloads.has_started("E3")).await;
    assert_eq!(queue.view().active_downloads, 1);
    assert_eq!(ids(&queue), ["E3"]);
}

#[tokio::test]
async fn only_failures_that_may_pass_are_tried_again() {
    let setup = Setup::new(|config| config.download.retry_delay_seconds = 1);
    let (queue, downloads) = (setup.start(), &setup.downloads);
    downloads.fail_with(Failed::for_good("the language is missing"));
    let first = queue.add(episode("E1")).item.id;
    eventually("E1 fails", || {
        progress(&queue, &first).state == State::Error
    })
    .await;
    assert_eq!(
        progress(&queue, &first).doing,
        "Error: the language is missing"
    );

    downloads.fail_with(Failed::for_now("no connection"));
    let second = queue.add(episode("E2")).item.id;
    eventually("E2 waits", || progress(&queue, &second).waits_for_retry()).await;
    assert_eq!(progress(&queue, &second).retries, 1);
    assert_eq!(queue.expected(), HashSet::from(["E2".to_owned()]));

    *downloads.failure.lock().unwrap() = None;
    downloads.finish("E2");
    eventually("E2 ends", || progress(&queue, &second).state == State::Done).await;
}

#[tokio::test]
async fn a_paused_queue_only_finishes_what_runs() {
    let setup = Setup::new(|_| ());
    let (queue, downloads) = (setup.start(), &setup.downloads);
    queue.pause_all(true);
    let id = queue.add(episode("E1")).item.id;
    a_moment().await;
    assert!(!downloads.has_started("E1"));
    assert!(queue.start(&id), "the user may still start one");
    queue.pause_all(false);
    assert!(!queue.view().is_paused);
}

#[tokio::test]
async fn the_queue_survives_a_restart() {
    let setup = Setup::new(|config| config.queue.auto_download = false);
    let states = [
        State::Paused,
        State::Cancelled,
        State::Downloading,
        State::Processing,
        State::Done,
        State::Error,
    ];
    let items = states.map(|state| with_state(&format!("{state:?}"), &format!("{state:?}"), state));
    setup.open().replace(items.into());

    let queue = setup.open();
    assert_eq!(
        ids(&queue),
        ["Paused", "Cancelled", "Downloading", "Processing"],
        "what is over is not kept"
    );
    assert_eq!(progress(&queue, "Paused").state, State::Paused);
    assert_eq!(progress(&queue, "Cancelled").state, State::Cancelled);
    assert_eq!(progress(&queue, "Downloading").state, State::Queued);
    assert_eq!(progress(&queue, "Processing").state, State::Queued);
    assert_eq!(setup.saved()[0]["downloadProgress"]["state"], "Paused");
    queue.clear();
    assert!(!setup.dir.path().join("queue.json").exists());
}

#[tokio::test]
async fn the_queue_of_the_csharp_app_is_read() {
    let setup = Setup::new(|config| config.queue.auto_download = false);
    let row = |id: &str, added: &str, state: u8| {
        json!({
            "Id": id,
            "Episode": {"Id": "GJWU2W0NM", "Title": "One", "SeriesId": null, "SelectedDubs": ["en-US"],
                "Versions": [{"AudioLocale": "ja-JP", "Guid": "G1", "media_guid": null}]},
            "DownloadProgress": {"State": state, "ResumeState": 1, "Percent": 40.5, "Doing": "Muxing...",
                "RetryAtUtc": null, "RetryAttemptCount": 0, "IsQueued": false},
            "AddedAt": added,
        })
    };
    let saved = json!([
        row("late", "2026-08-01T02:00:00+00:00", 0),
        row("early", "2026-08-01T01:00:00.1234567+00:00", 2),
    ]);
    std::fs::write(setup.dir.path().join("queue.json"), saved.to_string()).unwrap();

    let items = setup.open().view().items;
    assert_eq!(items.len(), 1, "one per episode");
    assert_eq!(items[0].id, "early");
    assert_eq!(items[0].progress, Progress::is(State::Queued, "Queued"));
    assert_eq!(
        items[0].episode.selected_dubs.as_deref().unwrap(),
        ["en-US"]
    );
    assert_eq!(items[0].episode.versions.as_ref().unwrap()[0].guid, "G1");
    assert_eq!(setup.saved().as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_queue_that_cannot_be_saved_is_reported() {
    let setup = Setup::new(|config| config.queue.auto_download = false);
    let path = setup.dir.path().join("queue.json");
    std::fs::create_dir(&path).unwrap();
    let queue = setup.open();
    assert!(!queue.add(episode("E1")).is_saved);
    let again = queue.add(episode("E1"));
    assert!(!again.is_new && !again.is_saved);

    // A damaged file is kept for the user, and a new one can be written.
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, "[{").unwrap();
    let queue = setup.open();
    assert!(queue.view().items.is_empty());
    assert!(queue.add(episode("E1")).is_saved);
    let files = std::fs::read_dir(setup.dir.path()).unwrap().flatten();
    let names = files.map(|file| file.file_name().into_string().unwrap());
    assert_eq!(names.filter(|name| name.contains(".corrupt-")).count(), 1);
}
