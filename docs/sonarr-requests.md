# Sonarr requests

With Sonarr enabled, requesting an episode chooses a source using your Crunchyroll account:

- **Premium:** Cruncharr registers the series in Sonarr, then uses its own download queue. New series start unmonitored and no Sonarr search is sent. Episodes already present in Sonarr are skipped unless Replace Existing Files is enabled. Completed, muxed files are submitted to Sonarr for import.
- **Signed out or without Premium:** Cruncharr registers the series and asks Sonarr to monitor and search the selected missing episodes. Sonarr uses its own indexers, download clients and quality profile. Nothing enters Cruncharr's download queue.

Viewing a show does not add it. The download/request button submits the selected episodes; requesting a season submits that season. Cruncharr checks current Sonarr files before searching, and suppresses repeated requests for the same episodes for 30 minutes. If multiple editions match, or if Sonarr has no series with that name, select the intended series in the dialog. The selection is saved with the series link. Films and OVAs that Crunchyroll lists on their own are often specials of their show in Sonarr, so choose the show. **Download without Sonarr** leaves the show out of Sonarr from then on; History can change that.

## Settings

Open **Settings → Sonarr**. Enable the connection and use **Test connection** first.

**Register Cruncharr downloads in Sonarr** enables registration and completed-file imports for Premium requests. **Use Sonarr without Premium** enables guest/free-account requests. Both default to on when Sonarr is enabled.

**Turn off Sonarr monitoring for Premium requests** also unmonitors an existing show so feeds cannot grab competing releases while Cruncharr supplies it. Turn this off to preserve existing monitoring. This does not cancel downloads or searches Sonarr has already started. Newly added Premium series always start unmonitored.

The same setting unmonitors each episode while it is in the Cruncharr queue. A queued
episode can wait behind other downloads and transcodes, and Sonarr's RSS feed previously
grabbed and imported a second copy during that wait. Monitoring is restored about ten
minutes after the episode leaves the queue, once its Sonarr import has finished. A failed
or removed download is restored the same way, so Sonarr can still fetch the episode.
If the import has still not finished a day after the episode left the queue, monitoring
is restored anyway. Episodes are held only after History has matched them to a Sonarr episode. The holds are
saved in `sonarr-monitoring-holds.json` beside the configuration, and turning the setting
off restores every held episode.

Choose a **quality profile** and **root folder** for new series. Automatic selects the most common profile and most used root folder in the existing Sonarr library. An empty library with multiple profiles needs an explicit profile selection. Existing series keep their profiles, paths and tags.

**Cruncharr download folder as seen by Sonarr** maps Cruncharr's output directory to the path Sonarr can access. For example, if the same host folder is mounted at `/downloads` in Cruncharr and `/incoming/cruncharr` in Sonarr, enter `/incoming/cruncharr`. Leave it blank when the full paths are identical. Sonarr needs access to the completed files; an API connection alone cannot transfer them. A per-series output override must remain under the mapped output directory, or use identical paths with the mapping blank.

Imports use the confirmed Sonarr series and episode IDs, even when the filename alone is unrecognized. Sonarr inspects the file before import; rejections stay pending and appear in request status. Imports copy into the Sonarr library. Files already inside the series folder use a rescan and need recognizable filenames; enable **Sonarr Naming / TVDB Numbering** when writing directly into the Sonarr series folder. Raw tracks produced with Skip Muxing are not submitted as completed episodes.

Each completed file is submitted on its own. A file without a confirmed Sonarr episode stays
pending and is retried, and the other files of the show are imported meanwhile. A pending
file that Sonarr already lists, for example after its own disk scan of the series folder, is
marked done without another import. A download queued under a dub's own episode ID is
imported as the episode History lists.

## Correcting a match

Cruncharr finds the series and episodes in Sonarr by their names, numbers and descriptions. Open a series in **History** to correct it: the button with the name of the Sonarr series changes the match of the whole series, and the link icon of an episode changes that of the episode. A yellow icon marks an episode without a match.

Your choice stays when everything is matched again, and files that still wait for their import follow it. **Not in Sonarr** leaves a series or an episode out: Cruncharr then downloads the series without registering or importing it. **Match automatically** takes a choice back.

## Background status

Pending searches and imports survive restarts in `/config/sonarr-requests.json`. A worker checks them every ten seconds and retries failed requests after a minute. It waits for Sonarr to finish populating a newly added series before matching episodes. Only confirmed episode identities are searched; unmatched selections stay pending.

**Settings → Sonarr → Refresh status** shows each request, missing metadata or import errors, pending work, and Sonarr's episode/file counts. Saved Browse badges and History file status refresh in the background about every ten minutes; opening History reads the current file status from Sonarr. An import scan completing does not itself prove that Sonarr accepted a file: the displayed file counts come from Sonarr. Inspect Sonarr's import logs if a scan completes without increasing the count.

**Schedule new episodes** uses the same account-based routing for future releases. Explicit Cruncharr subscriptions continue to run when Premium registration unmonitors a Sonarr series. Guest searches use Sonarr's language and quality rules; Cruncharr's dub/subtitle selections apply to Cruncharr downloads.
