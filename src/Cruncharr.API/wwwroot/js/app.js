        function readLocalStorage(key) {
            try { return localStorage.getItem(key); }
            catch (e) { return null; }
        }

        function writeLocalStorage(key, value) {
            try {
                localStorage.setItem(key, value);
                return true;
            } catch (e) {
                return false;
            }
        }

        function readSessionStorage(key) {
            try { return sessionStorage.getItem(key); }
            catch (e) { return null; }
        }

        function writeSessionStorage(key, value) {
            try {
                sessionStorage.setItem(key, value);
                return true;
            } catch (e) {
                return false;
            }
        }

        function removeSessionStorage(key) {
            try { sessionStorage.removeItem(key); }
            catch (e) { /* storage unavailable */ }
        }

        // API-key support. If the server is started with CRUNCHARR_API_KEY set, every
        // /api/* call must carry the key. We attach it from localStorage and, on a 401,
        // prompt for it once and reload. When no key is configured server-side, nothing
        // here changes behavior.
        (function () {
            const KEY = 'cruncharrApiKey';
            const realFetch = window.fetch.bind(window);
            window.fetch = function (input, init) {
                init = init || {};
                const url = typeof input === 'string' ? input : (input && input.url) || '';
                let isApi = false;
                try {
                    const parsedUrl = new URL(url, window.location.href);
                    isApi = parsedUrl.origin === window.location.origin && parsedUrl.pathname.startsWith('/api/');
                } catch (e) {
                    isApi = false;
                }
                if (isApi) {
                    const k = readLocalStorage(KEY);
                    if (k) {
                        const headers = new Headers(init.headers || (typeof input !== 'string' && input.headers) || {});
                        if (!headers.has('X-Api-Key')) headers.set('X-Api-Key', k);
                        init.headers = headers;
                    }
                }
                return realFetch(input, init).then(function (res) {
                    // Only treat a 401 as an API-key challenge when the server explicitly
                    // says so via "WWW-Authenticate: ApiKey" (set by the backend key gate).
                    // A failed Crunchyroll login also returns 401 but without this header,
                    // and must surface its real error to the caller instead of triggering
                    // a misleading "server requires an API key" prompt.
                    const challenge = res && res.headers ? (res.headers.get('WWW-Authenticate') || '') : '';
                    if (res && res.status === 401 && isApi && /apikey/i.test(challenge)) {
                        const entered = prompt('This Cruncharr server requires an API key. Enter it:');
                        if (entered && writeLocalStorage(KEY, entered)) location.reload();
                    }
                    return res;
                });
            };
        })();

        const sonarrChoices = new Map();
        let sonarrChoiceResolve = null;
        function finishSonarrChoice(tvdbId) {
            const resolve = sonarrChoiceResolve;
            sonarrChoiceResolve = null;
            closeModal();
            if (resolve) resolve(tvdbId);
        }

        function chooseSonarrSeries(candidates) {
            return new Promise(resolve => {
                sonarrChoiceResolve = resolve;
                document.getElementById('modal-title').textContent = 'Choose the matching series';
                document.getElementById('modal-body').innerHTML = `
                    <p class="hint">Confirm the series Sonarr should use. Similar titles can refer to different editions.</p>
                    <div class="row-list">${candidates.map(candidate => `
                        <div class="row-item">
                            <div class="row-text">
                                <div class="row-title">${escapeHtml(candidate.title)}${candidate.year ? ` (${Number(candidate.year)})` : ''}</div>
                                <div class="hint">TVDB ${Number(candidate.tvdbId)}</div>
                            </div>
                            <button class="header-btn" onclick="finishSonarrChoice(${Number(candidate.tvdbId)})">Use this series</button>
                        </div>`).join('')}</div>`;
                document.getElementById('modal-footer').innerHTML = '<button class="header-btn" onclick="finishSonarrChoice(null)">Cancel</button>';
                document.getElementById('modal').classList.add('active');
            });
        }

        async function sendDownloadRequest(options) {
            let response = await fetch('/api/v1/queue', options);
            if (response.status === 409) {
                const error = await response.clone().json().catch(() => ({}));
                if (Array.isArray(error.candidates) && error.candidates.length) {
                    let choice = sonarrChoices.get(error.seriesId);
                    if (!error.candidates.some(candidate => candidate.tvdbId === choice))
                        choice = await chooseSonarrSeries(error.candidates);
                    if (!choice) throw new Error('Request cancelled. No episodes were queued or searched.');
                    sonarrChoices.set(error.seriesId, choice);
                    response = await fetch('/api/v1/queue', { ...options,
                        body: JSON.stringify({ ...JSON.parse(options.body), sonarrTvdbId: choice }) });
                }
            }
            if (response.ok && config?.sonarr?.enabled) {
                sonarrLibraryCheckedAt = 0;
                void loadSonarrLibrary();
            }
            return response;
        }

        function downloadActionLabel() {
            return !authStatus?.isAuthenticated || !authStatus?.hasPremium
                ? config?.sonarr?.enabled && config?.sonarr?.searchWithoutPremium !== false ? 'Request in Sonarr' : 'Download'
                : 'Download with Cruncharr';
        }

        async function readQueueAdmission(response) {
            if (!response.ok) {
                const error = await response.json().catch(() => ({}));
                throw new Error(error.message || error.error || `HTTP ${response.status}`);
            }
            try {
                const data = await response.json();
                // The item is queued but would not survive a restart; tell the user why.
                if (data.persisted === false) showToast(data.message || 'The download queue could not be saved.', 'warning');
                return { added: data.added !== false, destination: data.destination || 'cruncharr', data };
            } catch (e) {
                // Compatibility with an older backend that returned no admission flag.
                return { added: true, data: null };
            }
        }

        function queueEpisodeIdentity(value) {
            const raw = value == null ? '' : String(value).trim();
            const numeric = Number(raw);
            return {
                episode: raw || null,
                // ASP.NET's QueueRequest keeps this field integer-only. A fractional/SP label is
                // sent through `episode` and the backend refetches its authoritative CR metadata.
                episodeNumber: Number.isInteger(numeric) && numeric > 0 ? numeric : 0
            };
        }

        let currentPage = 'downloads';
        let queueData = [];
        let historyData = [];
        let config = {};
        let authStatus = {};
        let calendarWeekOffset = 0;
        let historyViewMode = 'poster';
        let historySortField = ''; // '' keeps the server's saved order
        let settingsTab = 'general';
        let selectedEpisodes = new Set();
        let addDownloadSelectedSeries = null;

        let addDownloadSeriesData = null; // Stores EpisodeAndLanguage data from ListSeriesId
        let addDownloadEpisodeList = []; // Stores EpisodeDisplay list from ListSeriesId
        let selectedEpisodeDubs = new Map(); // episodeKey -> Set of selected dub locales
        let addDownloadPreferredAudio = '';
        let addDownloadPreferredAudioSource = '';
        let languagePrefsEnabled = false; // adaptive default language feature (loaded from /language-prefs)
        let _langSuggestShownFor = ''; // de-dupe the suggestion prompt within a session
        let historyRichData = []; // Cache for rich history data with episodes
        let historyRequest = null;
        let historyLoaded = false;
        const historyRequestGate = CruncharrCalendarRequests.createLatestRequestGate();
        const historyDetailGate = CruncharrCalendarRequests.createLatestRequestGate();
        let historySearchQuery = '';
        let historySearchPopupOpen = false;
        let isQueueGloballyPaused = false;
        let authIntervalId, historyIntervalId;
        let selectBrowseResultTimeout = null;
        let selectBrowseGeneration = 0;
        let globalSearchDebounce = null; // top-bar search debounce timer
        const globalSearchGate = CruncharrCalendarRequests.createLatestRequestGate();
        let globalSearchResults = [];    // last top-bar search results
        let sonarrLibraryIndex = null;
        let sonarrLibraryPromise = null;
        let sonarrLibraryCheckedAt = 0;
        let sonarrLibraryError = false;
        let sonarrLibraryInProgress = false;
        let sonarrLibraryPending = new Set();
        let sonarrLibraryRefreshTimer = null;
        let browseHideLibrary = false;
        let allBrowseSeries = [];        // full series list from /series/all (for client-side dub filter)
        let browseSeriesPromise = null;  // de-duplicates background/visible catalog requests
        let browseCatalogLoaded = false;
        let browseCatalogFetchedAt = 0;
        let browseFilteredSeries = [];
        let browseRenderedCount = 0;
        let browseLoadMoreObserver = null;
        let browseDubFilter = '';        // '' = all languages
        let browseRatingFilter = new Set(); // selected rating tier keys / raw codes; empty = all
        let historyFilterText = '';
        const calendarSeriesTitleCache = new Map(); // seriesId -> canonical title from /series/{id}/list
        const calendarRequestGate = CruncharrCalendarRequests.createLatestRequestGate();
        const seasonalRequestGate = CruncharrCalendarRequests.createLatestRequestGate();

        // Constants
        const AUTH_NOTIFICATION_THROTTLE_MS = 30000;
        const AUTH_WARNING_THROTTLE_MS = 60000;
        const HISTORY_POLL_INTERVAL_MS = 5000;
        const AUTH_STATUS_TIMEOUT_MS = 5000;
        const CONFIG_LOAD_TIMEOUT_MS = 10000;
        const SSE_MAX_RETRIES = 10;
        const SSE_BASE_RETRY_DELAY_MS = 3000;
        const SSE_MAX_RETRY_DELAY_MS = 60000;
        const FETCH_CONFIG_RETRY_DELAY_MS = 3000;
        const HISTORY_SEARCH_DEBOUNCE_MS = 200;
        const TOAST_DISPLAY_DURATION_MS = 3000;
        const BROWSE_RENDER_BATCH_SIZE = 96;
        const BROWSE_CACHE_KEY = 'cruncharrBrowseCatalogV3';
        const BROWSE_CACHE_TTL_MS = 15 * 60 * 1000;
        const ACTIVE_DROPDOWN_LISTENERS = new Map(); // id -> listener function

        document.addEventListener('DOMContentLoaded', async () => {
            // Start config load in the background — don't block the UI shell
            const configPromise = fetchConfig();
            setupProtectedImageLoading();
            loadLanguagePrefs(); // adaptive default language state (non-blocking)
            // Fetch version from backend (also non-blocking)
            fetch('/api/v1/health').then(res => res.ok ? res.json() : null).then(data => {
                if (data && data.version) {
                    const el = document.getElementById('version-info');
                    if (el) el.textContent = 'v' + String(data.version).split('+')[0];
                }
            }).catch(() => {});
            // Restore last visited page or default to downloads
            let savedPage = readLocalStorage('cruncharr_current_page') || 'downloads';
            const validPages = ['downloads','add-download','calendar','seasons','history','browse','seasonal','account','settings'];
            if (!validPages.includes(savedPage)) savedPage = 'downloads';
            loadPage(savedPage);
            updateNavigationState(savedPage);
            startPolling();
            setupNavigation();
            setupTextSelectionGuard();
            setupMultiSelectDropdowns();
            updateTopbarProfile();
            scheduleBrowsePrefetch();
            // Remove splash once app shell is rendered
            const splash = document.getElementById('loading-splash');
            if (splash) { splash.classList.add('hidden'); setTimeout(() => splash.remove(), 500); }
            // Await config in background — pages that need it will re-render on arrival
            // fetchConfig re-renders config-dependent pages when the first response arrives.
            await configPromise;
        });

        function setupMultiSelectDropdowns() {
            // Use event delegation for dynamically created selects
            document.body.addEventListener('mousedown', function(e) {
                const select = e.target.closest('select[multiple]');
                if (!select) return;
                const option = e.target.closest('option');
                if (!option) return;
                e.preventDefault();
                option.selected = !option.selected;
                select.dispatchEvent(new Event('change', { bubbles: true }));
            });
            document.body.addEventListener('mousemove', function(e) {
                if (e.target.closest('select[multiple]')) e.preventDefault();
            });
        }

        // Let users highlight + copy text inside clickable cards. Those cards navigate on click,
        // so drag-selecting their text used to fire the navigation and clear the selection ("can't
        // highlight text here"). In the capture phase, if a click lands while text is selected on a
        // clickable card (but not on an actual button/link/input), cancel it so the selection stays.
        function setupTextSelectionGuard() {
            document.addEventListener('click', (e) => {
                const sel = window.getSelection && window.getSelection();
                if (!sel || sel.toString().length === 0) return;
                // Don't interfere with real interactive controls.
                if (e.target.closest('button, a, input, textarea, select, label, .btn-icon, .header-btn, .toggle-switch, .dub-option')) return;
                // Any element wired with an inline onclick is a "clickable card" (episode rows,
                // search results, history/calendar/queue cards, …). If text is selected when the
                // click lands on one, treat it as a select gesture and cancel the navigation so
                // the highlight survives and can be copied.
                const card = e.target.closest('[onclick]');
                if (card) { e.stopPropagation(); e.preventDefault(); }
            }, true);
        }

        function setupNavigation() {
            document.querySelectorAll('.nav-item').forEach(item => {
                // The "More" button has its own onclick (opens the sheet) and no page.
                if (!item.dataset.page) return;
                item.addEventListener('click', (e) => {
                    e.preventDefault();
                    navigateTo(item.dataset.page);
                });
            });
            window.addEventListener('resize', () => updateNavigationState(currentPage));
        }

        function updateNavigationState(page) {
            document.querySelectorAll('.nav-item').forEach(i => i.classList.remove('active'));
            const escapedPage = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(page) : page.replace(/(["\\])/g, '\\$1');
            const navItem = document.querySelector(`.nav-item[data-page="${escapedPage}"]`);
            const isMobile = window.matchMedia('(max-width: 768px)').matches;
            const isMobileOverflow = navItem && (navItem.classList.contains('nav-secondary') || navItem.classList.contains('nav-mobile-overflow'));
            if (navItem && !(isMobile && isMobileOverflow)) {
                navItem.classList.add('active');
            } else {
                const more = document.querySelector('.nav-more');
                if (more) more.classList.add('active');
            }
        }

        async function navigateTo(page) {
            if (currentPage === 'settings') {
                if (window._settingsSaveTimer) {
                    clearTimeout(window._settingsSaveTimer); window._settingsSaveTimer = null;
                    if (!await startSettingsSave()) return false;
                } else if (window._settingsSavePromise && !await window._settingsSavePromise) return false;
            }
            writeLocalStorage('cruncharr_current_page', page);
            loadPage(page);
            // Secondary/system pages live behind More on phones; keep the visible destination
            // active rather than highlighting a hidden desktop sidebar item.
            updateNavigationState(page);
            closeMoreSheet();
        }

        // Mobile "More" bottom sheet (Seasons / Browse / Seasonal / Account / Settings).
        function toggleMoreSheet(event) {
            if (event) event.preventDefault();
            const sheet = document.getElementById('more-sheet');
            if (!sheet) return;
            const willOpen = !sheet.classList.contains('open');
            sheet.classList.toggle('open', willOpen);
            sheet.setAttribute('aria-hidden', willOpen ? 'false' : 'true');
            document.getElementById('mobile-more-nav')?.setAttribute('aria-expanded', willOpen ? 'true' : 'false');
            if (willOpen) requestAnimationFrame(() => sheet.querySelector('.more-sheet-heading button')?.focus());
        }
        function closeMoreSheet() {
            const sheet = document.getElementById('more-sheet');
            if (sheet) {
                sheet.classList.remove('open');
                sheet.setAttribute('aria-hidden', 'true');
            }
            document.getElementById('mobile-more-nav')?.setAttribute('aria-expanded', 'false');
        }

        function loadPage(page) {
            // Keep the top-right profile chip in sync (auth may not have been ready on
            // first load); cheap local call, refreshes on every navigation.
            if (typeof updateTopbarProfile === 'function') updateTopbarProfile();
            // Clear history polling when navigating away from history page
            if (currentPage === 'history' && page !== 'history' && historyIntervalId) {
                clearInterval(historyIntervalId);
                historyIntervalId = null;
                historyRequestGate.cancel();
                historyRequest = null;
                historyDetailGate.cancel();
            }
            if (currentPage === 'browse' && page !== 'browse') {
                disconnectBrowseLoadMoreObserver();
            }
            if (currentPage === 'calendar' && page !== 'calendar') {
                calendarRequestGate.cancel();
            }
            if (currentPage === 'seasonal' && page !== 'seasonal') {
                seasonalRequestGate.cancel();
            }
            // Clear any pending browse result timeout
            if (selectBrowseResultTimeout) {
                clearTimeout(selectBrowseResultTimeout);
                selectBrowseResultTimeout = null;
            }
            selectBrowseGeneration++;
            // Close history search popup if open
            if (historySearchPopupOpen) closeHistorySearchPopup();
            currentPage = page;
            const content = document.getElementById('content');
            if (content) content.scrollTop = 0;
            switch(page) {
                case 'downloads': renderDownloads(content); break;
                case 'add-download': renderAddDownload(content); break;
                case 'calendar': renderCalendar(content); break;
                case 'seasons': renderSeasons(content); break;
                case 'history': renderHistory(content); break;
                case 'browse': renderBrowse(content); break;
                case 'seasonal': renderSeasonal(content); break;
                case 'account': renderAccount(content); break;
                case 'settings': renderSettings(content); break;
                default:
                    console.warn('Unknown page:', page);
                    loadPage('downloads');
                    break;
            }
        }

        // ================== SHARED MARKUP ==================
        // One stroke-icon set on the sidebar's 24px grid. Icons take the text colour of the control
        // they sit in, so every theme colours them the same way (emoji brought their own colours).
        const ICONS = {
            alert: '<path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><path d="M12 9v4M12 17h.01"/>',
            calendar: '<rect x="3" y="4" width="18" height="18" rx="2"/><path d="M16 2v4M8 2v4M3 10h18"/>',
            check: '<path d="M20 6 9 17l-5-5"/>',
            chevronLeft: '<path d="m15 18-6-6 6-6"/>',
            chevronRight: '<path d="m9 18 6-6-6-6"/>',
            download: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3"/>',
            error: '<circle cx="12" cy="12" r="10"/><path d="m15 9-6 6M9 9l6 6"/>',
            eye: '<path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8S1 12 1 12z"/><circle cx="12" cy="12" r="3"/>',
            eyeOff: '<path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19M14.12 14.12a3 3 0 1 1-4.24-4.24M1 1l22 22"/>',
            film: '<rect x="2" y="3" width="20" height="18" rx="2"/><path d="M7 3v18M17 3v18M2 12h20M2 7.5h5M2 16.5h5M17 7.5h5M17 16.5h5"/>',
            grid: '<path d="M3 3h7v7H3zM14 3h7v7h-7zM14 14h7v7h-7zM3 14h7v7H3z"/>',
            info: '<circle cx="12" cy="12" r="10"/><path d="M12 16v-4M12 8h.01"/>',
            library: '<path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z"/>',
            link: '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>',
            list: '<path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01"/>',
            lock: '<rect x="3" y="11" width="18" height="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>',
            music: '<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>',
            pause: '<path d="M7 4v16M17 4v16"/>',
            play: '<path d="M6 4l14 8-14 8z"/>',
            plus: '<path d="M12 5v14M5 12h14"/>',
            refresh: '<path d="M23 4v6h-6M1 20v-6h6"/><path d="M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15"/>',
            retry: '<path d="M23 4v6h-6"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/>',
            save: '<path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/><path d="M17 21v-8H7v8M7 3v5h8"/>',
            search: '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.35-4.35"/>',
            sliders: '<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6"/>',
            sort: '<path d="M7 20V4M3 8l4-4 4 4M17 4v16M21 16l-4 4-4-4"/>',
            trash: '<path d="M3 6h18M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6M10 11v6M14 11v6M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
            user: '<path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/>',
            wrench: '<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>',
            x: '<path d="M18 6 6 18M6 6l12 12"/>',
            zap: '<path d="M13 2 3 14h9l-1 8 10-12h-9z"/>'
        };

        function icon(name) {
            return `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">${ICONS[name]}</svg>`;
        }

        // Artwork, or a placeholder icon when the URL is missing, unsafe or fails to load.
        function artwork(url, placeholder = 'film') {
            return url && isSafeUrl(url)
                ? `<img loading="lazy" decoding="async" ${imageSourceAttributes(url)} alt="" onerror="this.outerHTML=icon('${placeholder}')">`
                : icon(placeholder);
        }

        // `title` and `detail` are fixed interface text, not user or catalog data.
        function emptyState(iconName, title, detail = '', action = '') {
            return `
                <div class="empty-state">
                    <div class="empty-state-icon">${icon(iconName)}</div>
                    <div class="empty-state-title">${title}</div>
                    ${detail ? `<div>${detail}</div>` : ''}
                    ${action}
                </div>`;
        }

        function loadFailure(title, retryCall) {
            return emptyState('error', title, '', `<button class="header-btn" onclick="${retryCall}">${icon('retry')} Retry</button>`);
        }

        // Every poster grid (Browse, Seasonal, Seasons, History) uses this card, so artwork, badges
        // and text line up across pages. `title` and `lines` are plain text.
        function posterCard({ title, imageUrl, onclick = '', tooltip = '', isMovie = false, flag = '', library = '', lines = [], nextAir = '' }) {
            return `
                <div class="history-poster ${onclick ? 'clickable' : 'unavailable'}" ${onclick ? `onclick="${onclick}"` : ''} ${tooltip ? `title="${escapeHtmlAttribute(tooltip)}"` : ''}>
                    <div class="history-poster-img">
                        ${artwork(imageUrl)}
                        ${isMovie ? '<span class="poster-flag poster-type">Movie</span>' : ''}
                        ${flag ? `<span class="poster-flag">${flag}</span>` : ''}
                        ${library}
                    </div>
                    <div class="history-poster-info">
                        <div class="history-poster-title" title="${escapeHtmlAttribute(title)}">${escapeHtml(title)}</div>
                        ${lines.filter(Boolean).map(line => `<div class="history-poster-meta">${escapeHtml(line)}</div>`).join('')}
                        ${nextAir ? `<div class="history-poster-meta next-air">${escapeHtml(nextAir)}</div>` : ''}
                    </div>
                </div>`;
        }

        function countLabel(count, noun) {
            return `${count} ${noun}${count === 1 ? '' : 's'}`;
        }

        // ================== DOWNLOADS ==================
        function renderDownloads(container) {
            const removeFinished = config?.general?.removeFinishedDownload || false;
            const autoDownload = config?.queue?.autoDownload || false;
            
            const statTile = (id, label) => `
                <div class="card stat-tile">
                    <div class="stat-num" id="stat-${id}">-</div>
                    <div class="hint">${label}</div>
                </div>`;

            container.innerHTML = `
                <div class="page-title">Downloads</div>
                <div class="page-subtitle">Manage your download queue</div>

                <div class="queue-stats">
                    ${statTile('total', 'Total')}
                    ${statTile('active', 'Active')}
                    ${statTile('queued', 'Queued')}
                    ${statTile('completed', 'Completed')}
                    ${statTile('failed', 'Failed')}
                    ${statTile('retry', 'Retrying')}
                </div>

                <div class="queue-toolbar">
                    <label class="toggle-switch">
                        <input type="checkbox" id="toggle-remove-finished" ${removeFinished ? 'checked' : ''} onchange="toggleSetting('removeFinished', this.checked)">
                        <span class="toggle-slider"></span>
                        Remove finished
                    </label>
                    <label class="toggle-switch">
                        <input type="checkbox" id="toggle-auto-download" ${autoDownload ? 'checked' : ''} onchange="toggleSetting('autoDownload', this.checked)">
                        <span class="toggle-slider"></span>
                        Auto download
                    </label>
                    <div class="scheduler-control">
                        <span id="scheduler-status" class="hint" title="Checks scheduled series for new episodes">
                            <span id="scheduler-dot" class="status-dot"></span>
                            <span>Scheduler: <span id="scheduler-state">—</span></span>
                        </span>
                        <button class="header-btn" id="btn-scheduler-run" onclick="triggerScheduler()" title="Check scheduled series for new episodes now">
                            ${icon('zap')} <span>Run now</span>
                        </button>
                    </div>

                    <div class="queue-actions">
                        <button class="header-btn" id="btn-global-pause" onclick="toggleGlobalPause()" style="display:none;"></button>
                        <button class="header-btn" id="btn-pause-running" onclick="pauseRunning()" title="Pause the downloads that are running now" disabled>
                            ${icon('pause')} Pause running
                        </button>
                        <button class="header-btn" id="btn-retry-failed" onclick="retryFailed()" title="Retry every failed download" disabled>
                            ${icon('retry')} Retry failed
                        </button>
                        <button class="header-btn danger" onclick="clearQueue()" title="Remove every item from the queue">
                            ${icon('trash')} Clear queue
                        </button>
                    </div>
                </div>
                <div id="downloads-list">
                    <div class="loading"><div class="spinner"></div>Loading queue...</div>
                </div>
            `;
            fetchDownloads();
            fetchQueueStats();
            loadSchedulerStatus();
        }

        async function loadSchedulerStatus() {
            const stateEl = document.getElementById('scheduler-state');
            const dotEl = document.getElementById('scheduler-dot');
            if (!stateEl) return;
            try {
                const res = await fetch('/api/v1/scheduler/status');
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const d = await res.json();
                const running = d.isRunning ?? d.IsRunning ?? false;
                const lastRun = d.lastRun ?? d.LastRun ?? null;
                let label = running ? 'running…' : !d.enabled ? 'paused' : !d.subscriptions?.some(s => s.enabled) ? 'no subscriptions' : !d.canDownload ? 'Premium login needed' : 'waiting for next check';
                if (!running && lastRun && d.enabled && d.canDownload) {
                    const dt = new Date(lastRun);
                    if (!isNaN(dt)) label = `idle, last run ${dt.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`;
                }
                stateEl.textContent = label;
                if (dotEl) dotEl.className = `status-dot ${running ? 'ok' : ''}`;
            } catch (e) {
                stateEl.textContent = 'unavailable';
                if (dotEl) dotEl.className = 'status-dot error';
            }
        }

        async function triggerScheduler() {
            const btn = document.getElementById('btn-scheduler-run');
            const label = btn?.querySelector('span');
            if (btn) btn.disabled = true;
            if (label) label.textContent = 'Running…';
            try {
                const res = await fetch('/api/v1/scheduler/trigger', { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const result = await res.json().catch(() => ({}));
                showSchedulerRunToast(result.summary);
            } catch (e) {
                if (typeof showToast === 'function') showToast('Scheduler trigger failed', 'error');
            } finally {
                if (btn) btn.disabled = false;
                if (label) label.textContent = 'Run now';
                loadSchedulerStatus(); fetchQueueStats();
                if (currentPage === 'settings' && settingsTab === 'scheduler') await renderSchedulerSettings();
                if (currentPage === 'downloads') fetchDownloads();
            }
        }

        async function fetchQueueStats() {
            try {
                const res = await fetch('/api/v1/queue/stats');
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const data = await res.json();
                const stats = {
                    total: data.total, active: data.active, queued: data.queued,
                    completed: data.completed, failed: data.failed, retry: data.waitingForRetry
                };
                for (const [name, value] of Object.entries(stats)) {
                    const el = document.getElementById(`stat-${name}`);
                    if (!el) continue;
                    el.textContent = value ?? 0;
                    // Only counts that need attention are coloured; zeros stay quiet.
                    el.classList.toggle('is-zero', !value);
                }

                // Update global pause button
                isQueueGloballyPaused = data.isGloballyPaused || false;
                const pauseBtn = document.getElementById('btn-global-pause');
                if (pauseBtn) {
                    pauseBtn.style.display = 'inline-flex';
                    pauseBtn.innerHTML = isQueueGloballyPaused ? `${icon('play')} Resume queue` : `${icon('pause')} Pause queue`;
                    pauseBtn.title = isQueueGloballyPaused ? 'Let queued downloads start again' : 'Stop the queue from starting downloads';
                }
            } catch (e) {
                console.error('Failed to fetch queue stats:', e);
            }
        }

        let lastAuthNotification = 0;
        
        async function fetchDownloads() {
            try {
                const res = await fetch('/api/v1/queue');
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const data = await res.json();
                updateQueueData(data.items || []);
            } catch (e) {
                console.error('Failed to fetch downloads:', e);
            }
        }
        
        function updateQueueData(items) {
            queueData = items;
            const list = document.getElementById('downloads-list');
            if (!list) return;

                // Check for auth/subscription errors and show notifications
                const authErrors = queueData.filter(i => {
                    const doing = (i.downloadProgress?.doing || '').toLowerCase();
                    return doing.includes('not logged in') || 
                           doing.includes('subscription expired') ||
                           doing.includes('premium content') ||
                           doing.includes('subscription required');
                });
                
                if (authErrors.length > 0) {
                    const now = Date.now();
                    if (now - lastAuthNotification > AUTH_NOTIFICATION_THROTTLE_MS) {
                        lastAuthNotification = now;
                        const error = authErrors[0];
                        const doing = error.downloadProgress?.doing || '';
                        if (doing.includes('Not logged in')) {
                            showToast('You are not logged in. Please go to Account tab and log in.', 'error');
                        } else if (doing.includes('Subscription expired')) {
                            showToast('Your Crunchyroll subscription has expired. Please renew it.', 'error');
                        } else if (doing.includes('Premium content') || doing.includes('subscription required')) {
                            showToast('Premium subscription required for this content.', 'error');
                        }
                    }
                }

                const hasFailed = queueData.some(i => (i.downloadProgress?.state || '').toLowerCase() === 'error');
                const hasActive = queueData.some(i => (i.downloadProgress?.state || '').toLowerCase() === 'downloading');
                const retryBtn = document.getElementById('btn-retry-failed');
                const pauseBtn = document.getElementById('btn-pause-running');
                if (retryBtn) retryBtn.disabled = !hasFailed;
                if (pauseBtn) pauseBtn.disabled = !hasActive;

                if (queueData.length === 0) {
                    list.innerHTML = emptyState('download', 'Queue is empty', 'Add episodes to start downloading');
                    return;
                }

                list.innerHTML = queueData.map(item => {
                    const state = (item.downloadProgress?.state || 'queued').toLowerCase();
                    const isError = state === 'error';
                    const isDownloading = state === 'downloading';
                    // Processing (muxing/encoding) is also active work that can be paused/cancelled.
                    const isActive = isDownloading || state === 'processing';
                    const isPaused = state === 'paused';
                    const isDone = state === 'done';
                    const id = escapeJsString(item.id);
                    const percent = isDone ? 100 : (item.downloadProgress?.percent || 0);
                    const transfer = [
                        isActive && percent > 0 ? `${Math.round(percent)}%` : '',
                        formatDownloadSpeed(item.downloadProgress?.downloadSpeedBytes),
                        formatETA(item.downloadProgress?.time)
                    ].filter(Boolean).join(' · ');
                    const actionButton = (handler, iconName, title, style = '') =>
                        `<button class="btn-icon ${style}" onclick="${handler}" title="${title}" aria-label="${title}">${icon(iconName)}</button>`;
                    // A finished download has no state button: resuming it would download it again.
                    let stateButton = '';
                    if (state === 'queued' || state === 'waitingforretry') stateButton = actionButton(`startDownload('${id}')`, 'play', 'Start');
                    else if (isError) stateButton = actionButton(`retryDownload('${id}')`, 'retry', 'Retry');
                    else if (isActive) stateButton = actionButton(`togglePauseResume('${id}', true)`, 'pause', 'Pause (stops the current download/encode; Resume restarts it)');
                    else if (!isDone) stateButton = actionButton(`togglePauseResume('${id}', false)`, 'play', 'Resume');
                    const removeButtons = isDone
                        ? actionButton(`downloadQueueFile('${id}')`, 'save', 'Save a copy to this device')
                            + actionButton(`removeFromQueue('${id}')`, 'x', 'Remove from list (file kept on server)')
                            + actionButton(`deleteDownloadedFile('${id}')`, 'trash', 'Delete the downloaded file from the server', 'danger')
                        : actionButton(`removeFromQueue('${id}')`, 'trash', isActive ? 'Cancel and remove' : 'Remove', 'danger');
                    return `
                        <div class="download-item">
                            <div class="download-thumb">${artwork(item.episode?.thumbnailUrl)}</div>
                            <div class="download-content">
                                <div class="download-header">
                                    <div class="download-heading">
                                        <div class="download-title ${item.episode?.highlightAllAvailable ? 'highlight' : ''}">${escapeHtml(item.episode?.title) || 'Unknown'}</div>
                                        <div class="download-info" title="${escapeHtmlAttribute(item.infoText || item.infoTextHover || item.episode?.description || '')}">${escapeHtml(item.infoText || item.episode?.seriesTitle || '')}</div>
                                    </div>
                                    <div class="download-actions">${stateButton}${removeButtons}</div>
                                </div>
                                <div class="progress-container">
                                    <div class="progress-bar ${isDone ? 'complete' : ''} ${isError ? 'error' : ''}" style="width: ${percent}%"></div>
                                </div>
                                <div class="download-footer">
                                    <span class="${isError ? 'text-error' : isDone ? 'text-success' : ''}">${getDoingText(item.downloadProgress)}</span>
                                    <span class="download-transfer">${transfer}</span>
                                </div>
                            </div>
                        </div>
                    `;
                }).join('');
        }

        async function downloadQueueFile(id) {
            try {
                // Use fetch so the API-key wrapper attaches X-Api-Key. A plain anchor cannot
                // send headers, which made this action fail with 401 on protected instances.
                const res = await fetch(`/api/v1/queue/${encodeURIComponent(id)}/file`);
                if (!res.ok) throw new Error(`HTTP ${res.status}`);

                const blob = await res.blob();
                const disposition = res.headers.get('Content-Disposition') || '';
                const match = disposition.match(/filename\*?=(?:UTF-8''|\")?([^;\"]+)/i);
                let filename = match ? match[1].trim() : 'download';
                try { filename = decodeURIComponent(filename); } catch { /* Keep a literal % in a valid filename. */ }
                const url = URL.createObjectURL(blob);
                const link = document.createElement('a');
                link.href = url;
                link.download = filename;
                link.style.display = 'none';
                document.body.appendChild(link);
                link.click();
                link.remove();
                URL.revokeObjectURL(url);
            } catch (e) {
                showToast('Failed to save download', 'error');
            }
        }

        // ================== ADD DOWNLOAD ==================
        function renderAddDownload(container) {
            container.innerHTML = `
                <div class="page-title">Add Download</div>
                <div class="page-subtitle">${authStatus?.isAuthenticated && authStatus?.hasPremium ? 'Selected episodes download through Cruncharr' : 'Sonarr finds selected episodes using its own sources and quality profile'}</div>
                <div class="season-selector">
                    <button class="header-btn primary" id="add-btn" onclick="addSelectedToQueue()" disabled>${downloadActionLabel()}</button>
                    <label class="checkbox-label">
                        <input type="checkbox" id="add-all-checkbox" onchange="toggleAddAll(this.checked)">
                        Select all
                    </label>
                    <button class="header-btn" id="series-schedule" style="display:none" onclick="toggleSeriesSchedule(this)">Schedule new episodes</button>
                    <button class="header-btn" id="music-btn" onclick="showFeaturedMusic()" style="display:none;">
                        ${icon('music')} Music
                    </button>
                    <div class="season-picker">
                        <select class="form-select" id="season-dropdown" aria-label="Season and edition" onchange="onSeasonChange(this.value)">
                            <option>Select season</option>
                        </select>
                    </div>
                </div>
                <div id="add-edition-note" class="edition-note" hidden aria-live="polite"></div>
                <div id="add-default-hint" class="hint info-line" style="display:none;"></div>
                <div id="add-episodes-list">
                    ${emptyState('search', 'Search for a series', 'Use the search bar at the top to find a series by name or paste a URL')}
                </div>
            `;
        }

        // ===== Top-bar global search (Seerr-style) =====
        function closeGlobalSearch() {
            clearTimeout(globalSearchDebounce);
            globalSearchGate.cancel();
            globalSearchResults = [];
            const popup = document.getElementById('global-search-popup');
            if (popup) { popup.innerHTML = ''; popup.style.display = 'none'; }
        }

        function localSearchResults(query) {
            const text = query.toLowerCase();
            const terms = text.split(/\s+/).filter(Boolean);
            const rank = series => {
                const title = (series.title || '').toLowerCase();
                return title === text ? 0 : title.startsWith(text) ? 1 : title.includes(text) ? 2 : 3;
            };
            return allBrowseSeries
                .filter(series => terms.every(term => (series.title || '').toLowerCase().includes(term)))
                .sort((a, b) => rank(a) - rank(b) || a.title.localeCompare(b.title))
                .slice(0, 30);
        }

        function renderGlobalSearchResults(results, emptyMessage = 'No results found') {
            const popup = document.getElementById('global-search-popup');
            if (!popup) return;
            globalSearchResults = results;
            popup.style.display = 'block';
            if (results.length === 0) {
                popup.innerHTML = `<div class="popup-note">${escapeHtml(emptyMessage)}</div>`;
                return;
            }
            popup.innerHTML = globalSearchResults.map(s => `
                <div class="search-result-item" onclick="${s.contentType === 'episode'
                    ? `selectGlobalEpisode('${escapeJsString(s.seriesId || '')}', '${escapeJsString(s.id)}', '${escapeJsString((s.audioLocales || [])[0] || '')}')`
                    : `selectGlobalResult('${escapeJsString(s.id)}')`}">
                    <div class="search-result-poster">${artwork(s.coverArtUrl || s.thumbnailUrl)}</div>
                    <div class="search-result-info">
                        <div class="search-result-title">${escapeHtml(s.title)}</div>
                        <div class="search-result-type">${s.contentType === 'episode'
                            ? `Episode · ${escapeHtml(s.seriesTitle || '')}`
                            : `${s.contentType === 'movie_listing' ? 'Movie' : 'Series'} ${libraryIndicator(s)}`}</div>
                        <div class="search-result-desc">${escapeHtml(s.description || '')}</div>
                    </div>
                </div>
            `).join('');
        }

        function onGlobalSearchInput(value) {
            closeGlobalSearch();
            const query = value.trim();
            if (!query) return;
            if (!browseCatalogLoaded) restoreBrowseCatalog();
            // The prefetched catalog gives immediate matches while remote search fills gaps.
            renderGlobalSearchResults(localSearchResults(query), 'Searching…');
            globalSearchDebounce = setTimeout(() => doGlobalSearch(query), 200);
        }

        function onGlobalSearchEnter() {
            clearTimeout(globalSearchDebounce);
            const input = document.getElementById('global-search');
            if (input && input.value.trim()) doGlobalSearch(input.value.trim());
        }

        async function doGlobalSearch(query) {
            if (/^https?:\/\//i.test(query)) {
                try {
                    const url = new URL(query);
                    if (!/^(www\.)?crunchyroll\.com$/i.test(url.hostname)) throw new Error('Use a Crunchyroll series or episode URL.');
                    const match = url.pathname.match(/\/(series|watch)\/([A-Za-z0-9_-]+)/);
                    if (!match) throw new Error('Use a Crunchyroll series or episode URL.');
                    closeGlobalSearch();
                    if (match[1] === 'series') { await selectBrowseResult(match[2]); return; }
                    const response = await fetch('/api/v1/series/resolve-episode/' + encodeURIComponent(match[2]));
                    if (!response.ok) throw new Error('Could not load this episode.');
                    const episode = await response.json();
                    if (config?.addDownload?.singleEpisodeInstantAdd && authStatus?.isAuthenticated && authStatus?.hasPremium) {
                        await addEpisodeToQueue(episode.id, episode.seriesTitle, episode.episode, episode.thumbnailUrl, episode.audioLocale);
                    } else {
                        await selectBrowseResult(episode.seriesId, { episodeId: episode.id, audioLocale: episode.audioLocale });
                    }
                } catch (e) { showToast(e.message, 'error'); }
                return;
            }
            const popup = document.getElementById('global-search-popup');
            if (!popup) return;
            const request = globalSearchGate.begin();
            const local = localSearchResults(query);
            renderGlobalSearchResults(local, 'Searching…');
            try {
                const res = await fetch(`/api/v1/series/search?query=${encodeURIComponent(query)}`, { signal: request.signal });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const results = await res.json();
                if (!globalSearchGate.isCurrent(request)) return;
                if (!Array.isArray(results)) throw new Error('Invalid search response');
                const merged = [...results, ...localSearchResults(query)];
                renderGlobalSearchResults(Array.from(new Map(merged.map(series => [series.id, series])).values()).slice(0, 50));
            } catch (e) {
                if (!globalSearchGate.isCurrent(request) || e.name === 'AbortError') return;
                const cached = localSearchResults(query);
                renderGlobalSearchResults(cached, 'Search unavailable. Please try again.');
                if (cached.length) popup.insertAdjacentHTML('beforeend', '<div class="popup-note">Showing cached matches. Live search is unavailable.</div>');
            } finally {
                globalSearchGate.finish(request);
            }
        }

        function selectGlobalResult(seriesId) {
            if (config?.addDownload?.searchAddToHistory && config?.history?.enabled) {
                fetch('/api/v1/history/update-series/' + encodeURIComponent(seriesId), { method: 'POST' })
                    .then(async r => { if (!r.ok || !(await r.json()).success) throw new Error('Could not add series to History.'); })
                    .catch(e => showToast(e.message, 'error'));
            }
            closeGlobalSearch();
            const input = document.getElementById('global-search');
            if (input) input.value = '';
            selectBrowseResult(seriesId);
        }

        // An episode found by name opens its show with that episode selected, like a pasted link.
        function selectGlobalEpisode(seriesId, episodeId, audioLocale) {
            closeGlobalSearch();
            const input = document.getElementById('global-search');
            if (input) input.value = '';
            selectBrowseResult(seriesId, { episodeId, audioLocale });
        }

        document.addEventListener('click', (e) => {
            const wrap = document.querySelector('.global-search');
            if (wrap && !wrap.contains(e.target)) closeGlobalSearch();
        });

        async function onSeasonChange(seasonId) {
            if (!seasonId || !addDownloadSelectedSeries) return;
            // Filter episodes by selected season
            const filtered = addDownloadEpisodeList.filter(ep => ep.id === seasonId);
            const note = document.getElementById('add-edition-note');
            if (note) {
                const edition = filtered[0]?.edition;
                note.hidden = !edition;
                note.innerHTML = edition
                    ? `${renderEditionBadge(edition)} <span>${escapeHtml(edition.explanation)}</span>${edition.sourceUrl && isSafeUrl(edition.sourceUrl) ? ` <a href="${escapeHtmlAttribute(edition.sourceUrl)}" target="_blank" rel="noopener noreferrer">Source</a>` : ''}`
                    : '';
            }
            selectedEpisodes.clear();
            renderAddEpisodesMultiDub(filtered);
        }

        function renderEditionBadge(edition) {
            if (!edition) return '';
            return `<span class="edition-badge${edition.label === 'Edition unknown' ? ' edition-unknown' : ''}" title="${escapeHtmlAttribute(edition.explanation)}">${escapeHtml(edition.label)}</span>`;
        }

        // Crunchyroll sends "und" when it has not set an episode's audio language.
        function dubName(variant) {
            const name = variant.lang?.name || variant.item?.audioLocale || 'und';
            return name === 'und' ? 'Unknown' : name;
        }

        function renderAddEpisodesMultiDub(episodesToRender) {
            const list = document.getElementById('add-episodes-list');
            const allCheckbox = document.getElementById('add-all-checkbox');
            const addBtn = document.getElementById('add-btn');
            if (!list) return;
            const seasonId = document.getElementById('season-dropdown')?.value;
            const episodes = episodesToRender || (seasonId ? addDownloadEpisodeList.filter(ep => ep.id === seasonId) : addDownloadEpisodeList);
            const allChecked = selectedEpisodes.size === episodes.length && episodes.length > 0;
            if (allCheckbox) allCheckbox.checked = allChecked;
            // Stays disabled while a submission is running (see addSelectedToQueue).
            if (addBtn) addBtn.disabled = isAddingToQueue || selectedEpisodes.size === 0;

            if (episodes.length === 0) {
                list.innerHTML = emptyState('search', 'No episodes found');
                return;
            }

            // Season-level language bar: pick a language once and apply it to every
            // episode that offers it (toggles off if already applied to all).
            const seasonLocaleNames = new Map();
            const seasonLocaleEps = new Map();
            episodes.forEach(ep => {
                const d = addDownloadSeriesData[ep.e];
                if (!d || !d.variants) return;
                d.variants.forEach(v => {
                    const loc = v.lang?.crLocale || v.item?.audioLocale;
                    if (!loc) return;
                    if (!seasonLocaleNames.has(loc)) seasonLocaleNames.set(loc, dubName(v));
                    if (!seasonLocaleEps.has(loc)) seasonLocaleEps.set(loc, new Set());
                    seasonLocaleEps.get(loc).add(ep.e);
                });
            });
            let seasonDubBarHtml = '';
            if (seasonLocaleNames.size > 0 && episodes.length > 1) {
                const chips = Array.from(seasonLocaleNames.entries()).map(([loc, name]) => {
                    const eps = Array.from(seasonLocaleEps.get(loc) || []);
                    const allOn = eps.length > 0 && eps.every(k => selectedEpisodeDubs.get(k)?.has(loc));
                    return `<button type="button" class="dub-option ${allOn ? 'selected' : ''}" aria-pressed="${allOn}" onclick="applySeasonDub('${escapeJsString(loc)}')">${escapeHtml(name)}</button>`;
                }).join('');
                seasonDubBarHtml = `
                    <div class="season-dub-bar">
                        <span class="season-dub-label">Apply language to all episodes</span>
                        <div class="season-dub-chips">${chips}</div>
                    </div>`;
            }

            list.innerHTML = seasonDubBarHtml + episodes.map(ep => {
                const epKey = ep.e;
                const isSelected = selectedEpisodes.has(epKey);
                const epData = addDownloadSeriesData[epKey];
                const selectedDubs = selectedEpisodeDubs.get(epKey) || new Set();
                
                // Build dub language options
                let dubOptionsHtml = '';
                if (epData && epData.variants && epData.variants.length > 0) {
                    const dubMap = new Map();
                    epData.variants.forEach(v => {
                        const locale = v.lang?.crLocale || v.item?.audioLocale || 'unknown';
                        const name = dubName(v);
                        const isPremium = v.item?.isPremiumOnly || false;
                        if (!dubMap.has(locale)) {
                            dubMap.set(locale, { name, isPremium });
                        }
                    });
                    
                    dubOptionsHtml = Array.from(dubMap.entries()).map(([locale, info]) => {
                        const isSelected = selectedDubs.has(locale);
                        const premiumClass = info.isPremium ? 'premium' : '';
                        return `
                            <button type="button" class="dub-option ${isSelected ? 'selected' : ''} ${premiumClass}" aria-pressed="${isSelected}" onclick="event.stopPropagation(); toggleDubSelection('${escapeJsString(epKey)}', '${escapeJsString(locale)}')">${escapeHtml(info.name)}</button>
                        `;
                    }).join('');
                }
                
                return `
                    <div class="episode-multi-dub ${isSelected ? 'selected' : ''}" data-episode-key="${escapeHtmlAttribute(epKey)}" onclick="toggleEpisodeSelectionMultiDub('${escapeJsString(epKey)}')">
                        <div class="episode-thumb">${artwork(ep.img)}</div>
                        <div class="episode-info">
                            <div class="episode-title">${escapeHtml(ep.name) || 'Unknown Episode'}</div>
                            <div class="episode-meta">${escapeHtml(addDownloadEpisodeMeta(ep))} ${renderEditionBadge(ep.edition)}</div>
                            ${ep.description ? `<div class="episode-desc">${escapeHtml(ep.description)}</div>` : ''}
                            <div class="dub-selector">
                                <span class="dub-section-label">Audio</span>
                                ${dubOptionsHtml || '<span class="hint">No dubs available</span>'}
                            </div>
                        </div>
                        <input type="checkbox" class="episode-check" aria-label="Select episode" ${isSelected ? 'checked' : ''} onclick="event.stopPropagation(); toggleEpisodeSelectionMultiDub('${escapeJsString(epKey)}')">
                    </div>
                `;
            }).join('');
        }

        function toggleEpisodeSelectionMultiDub(epKey) {
            if (selectedEpisodes.has(epKey)) {
                selectedEpisodes.delete(epKey);
            } else {
                selectedEpisodes.add(epKey);
                // If no dubs selected yet for this episode, default to the preferred audio only
                // (CR profile pref, fallback config default, then first available) - NOT every dub,
                // so a checked episode doesn't silently pull the ja-JP original alongside.
                if (!selectedEpisodeDubs.has(epKey)) {
                    const epData = addDownloadSeriesData[epKey];
                    if (epData && epData.variants) {
                        const availableDubs = epData.variants.map(v => v.lang?.crLocale || v.item?.audioLocale).filter(Boolean);
                        const preferredAudio = addDownloadPreferredAudio || authStatus?.preferredAudioLanguage || config?.download?.defaultAudio || 'ja-JP';
                        const selected = new Set();
                        const availablePreferred = findMatchingLocale(availableDubs, preferredAudio);
                        if (availablePreferred) selected.add(availablePreferred);
                        else if (availableDubs.length > 0 && addDownloadPreferredAudioSource !== 'Calendar filter') selected.add(availableDubs[0]);
                        if (selected.size > 0) {
                            selectedEpisodeDubs.set(epKey, selected);
                        } else if (addDownloadPreferredAudioSource === 'Calendar filter') {
                            selectedEpisodes.delete(epKey);
                            showToast(`Audio ${preferredAudio} is not available for this episode`, 'info');
                        }
                    } else if (addDownloadPreferredAudioSource === 'Calendar filter') {
                        selectedEpisodes.delete(epKey);
                        showToast(`Audio ${preferredAudio} is not available for this episode`, 'info');
                    }
                }
            }
            renderAddEpisodesMultiDub();
        }

        // Pull the CURRENT Crunchyroll account language (preferred audio/sub) so a change made on
        // crunchyroll.com is reflected in Add Download without a re-login. Lightweight account GET.
        async function refreshAuthStatus(isCurrent = () => true) {
            try {
                const r = await fetch('/api/v1/auth/status?refresh=true');
                if (r.ok) {
                    const refreshedStatus = await r.json();
                    if (isCurrent()) authStatus = refreshedStatus;
                }
            } catch (e) { /* non-fatal: fall back to cached authStatus */ }
        }

        // Show WHY a language is pre-selected in Add Download, so the default isn't a mystery.
        // Source priority matches the seed: CR account preferred audio > Settings Default Audio.
        function updateAddDefaultHint(preferredAudio, sourceOverride = '') {
            const el = document.getElementById('add-default-hint');
            if (!el) return;
            let src;
            if (sourceOverride) src = sourceOverride;
            else if (authStatus?.preferredAudioLanguage) src = 'your Crunchyroll account';
            else if (config?.download?.defaultAudio) src = 'Settings → Default Audio';
            else src = 'the app default';
            el.innerHTML = `${icon('info')} <span>Audio pre-selected: <strong>${escapeHtml(languageName(preferredAudio))}</strong> (from ${src}). Changes here only affect this download.</span>`;
            el.style.display = 'flex';
        }

        function toggleDubSelection(epKey, locale) {
            const selectedDubs = selectedEpisodeDubs.get(epKey) || new Set();
            if (selectedDubs.has(locale)) {
                selectedDubs.delete(locale);
                if (selectedDubs.size === 0) {
                    selectedEpisodeDubs.delete(epKey);
                    selectedEpisodes.delete(epKey);
                } else {
                    selectedEpisodeDubs.set(epKey, selectedDubs);
                }
            } else {
                selectedDubs.add(locale);
                selectedEpisodeDubs.set(epKey, selectedDubs);
                // Auto-select episode if at least one dub is selected
                if (!selectedEpisodes.has(epKey)) {
                    selectedEpisodes.add(epKey);
                }
            }
            renderAddEpisodesMultiDub();
        }

        // Apply (or remove) one dub language across every visible episode that offers it.
        function applySeasonDub(locale) {
            const seasonId = document.getElementById('season-dropdown')?.value;
            const episodes = seasonId
                ? addDownloadEpisodeList.filter(ep => ep.id === seasonId)
                : addDownloadEpisodeList;
            const epsWith = episodes.filter(ep => {
                const d = addDownloadSeriesData[ep.e];
                return d?.variants?.some(v => (v.lang?.crLocale || v.item?.audioLocale) === locale);
            });
            if (epsWith.length === 0) return;
            const allOn = epsWith.every(ep => selectedEpisodeDubs.get(ep.e)?.has(locale));
            epsWith.forEach(ep => {
                const set = selectedEpisodeDubs.get(ep.e) || new Set();
                if (allOn) {
                    set.delete(locale);
                    if (set.size === 0) { selectedEpisodeDubs.delete(ep.e); selectedEpisodes.delete(ep.e); }
                    else selectedEpisodeDubs.set(ep.e, set);
                } else {
                    set.add(locale);
                    selectedEpisodeDubs.set(ep.e, set);
                    selectedEpisodes.add(ep.e);
                }
            });
            renderAddEpisodesMultiDub();
        }

        function toggleAddAll(checked) {
            // Only act on the episodes currently displayed (season filter applied),
            // otherwise hidden episodes from other seasons get queued too
            const currentSeasonId = document.getElementById('season-dropdown')?.value;
            const visibleEpisodes = currentSeasonId
                ? addDownloadEpisodeList.filter(ep => ep.id === currentSeasonId)
                : addDownloadEpisodeList;
            if (checked) {
                const preferredAudio = addDownloadPreferredAudio || authStatus?.preferredAudioLanguage || config?.download?.defaultAudio || 'ja-JP';
                let unavailableCount = 0;
                visibleEpisodes.forEach(ep => {
                    const epKey = ep.e;
                    selectedEpisodes.add(epKey);
                    // Default each episode to the preferred audio only (not every dub), unless the
                    // user already chose dubs for it - keep their explicit picks.
                    const epData = addDownloadSeriesData[epKey];
                    if (epData && epData.variants && !selectedEpisodeDubs.has(epKey)) {
                        const availableDubs = epData.variants.map(v => v.lang?.crLocale || v.item?.audioLocale).filter(Boolean);
                        const selected = new Set();
                        const availablePreferred = findMatchingLocale(availableDubs, preferredAudio);
                        if (availablePreferred) selected.add(availablePreferred);
                        else if (availableDubs.length > 0 && addDownloadPreferredAudioSource !== 'Calendar filter') selected.add(availableDubs[0]);
                        if (selected.size > 0) {
                            selectedEpisodeDubs.set(epKey, selected);
                        } else if (addDownloadPreferredAudioSource === 'Calendar filter') {
                            selectedEpisodes.delete(epKey);
                            unavailableCount++;
                        }
                    } else if ((!epData || !epData.variants) && addDownloadPreferredAudioSource === 'Calendar filter') {
                        selectedEpisodes.delete(epKey);
                        unavailableCount++;
                    }
                });
                if (unavailableCount > 0) {
                    showToast(`${unavailableCount} episode(s) do not offer calendar-selected audio ${preferredAudio}`, 'info');
                }
            } else {
                selectedEpisodes.clear();
                selectedEpisodeDubs.clear();
            }
            renderAddEpisodesMultiDub();
        }

        // Release order for queue submissions: season, then episode number. Non-numeric
        // values (specials) go after the numbered ones; ties keep their original order.
        function compareReleaseOrder(a, b) {
            for (const field of ['season', 'episodeNumber']) {
                const x = Number.parseFloat(a?.[field]), y = Number.parseFloat(b?.[field]);
                const xNumber = Number.isFinite(x), yNumber = Number.isFinite(y);
                if (xNumber && yNumber && x !== y) return x - y;
                if (xNumber !== yNumber) return xNumber ? -1 : 1;
            }
            return 0;
        }

        let isAddingToQueue = false;
        // Each episode is submitted on its own, and with Sonarr enabled each one is registered
        // there first, so a full season takes a while. The button shows the progress and stays
        // disabled meanwhile; it used to look idle, and the extra clicks were silently ignored.
        function setAddButtonProgress(text) {
            const addBtn = document.getElementById('add-btn');
            if (!addBtn) return;
            addBtn.disabled = isAddingToQueue || selectedEpisodes.size === 0;
            addBtn.textContent = text || downloadActionLabel();
            if (isAddingToQueue) addBtn.setAttribute('aria-busy', 'true');
            else addBtn.removeAttribute('aria-busy');
        }

        async function addSelectedToQueue() {
            if (isAddingToQueue) return;
            const epKeys = Array.from(selectedEpisodes);
            if (epKeys.length === 0) return;
            
            isAddingToQueue = true;
            setAddButtonProgress('Preparing…');
            try {
                // ItemSelectMultiDub applies one dub list to every episode in a request. Group
                // episodes by their own selected dub set so per-episode choices stay isolated.
                const groups = new Map();
                epKeys.forEach(epKey => {
                    if (addDownloadSeriesData[epKey]) {
                        const dubs = Array.from(selectedEpisodeDubs.get(epKey) || ['ja-JP']).sort();
                        const groupKey = JSON.stringify(dubs);
                        if (!groups.has(groupKey)) groups.set(groupKey, { dubs, episodes: {}, epKeys: [] });
                        const group = groups.get(groupKey);
                        group.episodes[epKey] = addDownloadSeriesData[epKey];
                        group.epKeys.push(epKey);
                    }
                });
                
                if (groups.size === 0) {
                    showToast('No valid episodes selected', 'error');
                    return;
                }
                
                const queueItems = {};
                const groupedItems = await Promise.all(Array.from(groups.values(), async group => {
                    const res = await fetch('/api/v1/series/item-select-multi-dub', {
                        method: 'POST',
                        headers: { 'Content-Type': 'application/json' },
                        body: JSON.stringify({
                            episodes: group.episodes,
                            dubLang: group.dubs,
                            all: false,
                            e: group.epKeys
                        })
                    });

                    if (!res.ok) {
                        const err = await res.json().catch(() => ({}));
                        throw new Error(err.message || 'ItemSelectMultiDub failed');
                    }
                    return res.json();
                }));
                groupedItems.forEach(items => Object.assign(queueItems, items));
                if (!Object.keys(queueItems).length) throw new Error('No episodes matched the selection. Check the selected audio languages.');
                
                // Add each queue item to the queue
                let added = 0;
                const markAsWatched = config?.crunchyroll?.markAsWatched || false;
                // Episodes are grouped by dub selection above, so submit them in release order;
                // the queue starts downloads in submission order.
                const orderedItems = Object.entries(queueItems)
                    .map((entry, index) => ({ entry, index }))
                    .sort((a, b) => compareReleaseOrder(a.entry[1], b.entry[1]) || a.index - b.index)
                    .map(({ entry }) => entry);
                for (const [index, [key, item]] of orderedItems.entries()) {
                    if (item && item.episodeId) {
                        setAddButtonProgress(`Adding ${index + 1} of ${orderedItems.length}…`);
                        const queueRes = await sendDownloadRequest({
                            method: 'POST',
                            headers: { 'Content-Type': 'application/json' },
                            body: JSON.stringify({
                                episodeId: item.episodeId,
                                title: item.episodeTitle || item.title || '',
                                seriesTitle: item.seriesTitle || addDownloadSelectedSeries?.title || '',
                                seasonNumber: item.season || 1,
                                ...queueEpisodeIdentity(item.episodeNumber),
                                thumbnailUrl: item.image || '',
                                coverArtUrl: addDownloadSelectedSeries?.coverArtUrl || '',
                                selectedDubs: item.selectedDubs || [],
                                selectedSubs: item.downloadSubs || [],
                                hslang: item.hslang || 'none',
                                videoQuality: item.videoQuality || null
                                // NOTE: deliberately NOT sending `versions`. The ItemSelectMultiDub
                                // variants carry the BASE episode guid (item.id) for every dub and
                                // have no per-version MediaGuid, so a posted versions array made the
                                // backend stream the ORIGINAL (ja-JP) audio while labelling it the
                                // requested dub ("English label, Japanese audio"). With versions
                                // omitted, DownloadService re-fetches the real per-dub guid+MediaGuid
                                // from Crunchyroll (the same path a bare queue POST uses) and picks
                                // the correct dub stream.
                            })
                        });
                        const admission = await readQueueAdmission(queueRes);
                        if (admission.added) {
                            added++;
                            // Mark as watched if enabled
                            if (markAsWatched && item.data?.[0]?.mediaId) {
                                try {
                                    await fetch(`/api/v1/series/episodes/${encodeURIComponent(item.data[0].mediaId)}/mark-watched`, { method: 'POST' });
                                } catch (e) {
                                    console.warn('Failed to mark as watched:', e);
                                }
                            }
                        } else {
                            console.warn('Failed to add episode to queue:', key, queueRes.status);
                        }
                    }
                }
                
                showToast(added ? `Submitted ${added} episode request(s)` : 'Selected episodes are already available or queued.', added ? 'success' : 'info');
                selectedEpisodes.clear();
                selectedEpisodeDubs.clear();
                renderAddEpisodesMultiDub();
                checkLanguageSuggestion();
            } catch (e) {
                console.error('Failed to add to queue:', e);
                showToast('Failed to add to queue: ' + e.message, 'error');
            } finally {
                isAddingToQueue = false;
                setAddButtonProgress();
            }
        }

        // ── Adaptive default language (opt-in, confirm-by-prompt) ──────────────────
        async function loadLanguagePrefs() {
            try {
                const res = await fetch('/api/v1/language-prefs');
                if (!res.ok) return;
                const d = await res.json();
                languagePrefsEnabled = !!d.enabled;
            } catch (e) { /* non-fatal */ }
        }

        async function toggleAdaptiveLang(enabled) {
            languagePrefsEnabled = enabled;
            try {
                await fetch('/api/v1/language-prefs/enabled', {
                    method: 'POST', headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ enabled })
                });
                showToast(enabled ? 'Adaptive language defaults on' : 'Adaptive language defaults off', 'success');
            } catch (e) { showToast('Failed to update setting', 'error'); }
        }

        async function resetAdaptiveLang(btn) {
            try {
                if (btn) btn.disabled = true;
                const res = await fetch('/api/v1/language-prefs/reset', { method: 'POST' });
                showToast(res.ok ? 'Learned languages reset' : 'Reset failed', res.ok ? 'success' : 'error');
            } catch (e) { showToast('Reset failed', 'error'); }
            finally { if (btn) btn.disabled = false; }
        }

        // After a download is queued, ask the backend whether a language now dominates enough to
        // suggest as the default. Shows a non-blocking prompt; user accepts / snoozes / declines.
        async function checkLanguageSuggestion() {
            if (!languagePrefsEnabled) return;
            try {
                const res = await fetch('/api/v1/language-prefs');
                if (!res.ok) return;
                const d = await res.json();
                const s = d.suggestion;
                if (!s || !s.locale) return;
                const tag = `${s.category}:${s.locale}`;
                if (_langSuggestShownFor === tag) return; // don't repeat within a session
                _langSuggestShownFor = tag;
                showLanguageSuggestionPrompt(s);
            } catch (e) { /* non-fatal */ }
        }

        function showLanguageSuggestionPrompt(s) {
            document.getElementById('lang-suggest-prompt')?.remove();
            const kind = s.category === 'sub' ? 'subtitle' : 'audio';
            const el = document.createElement('div');
            el.id = 'lang-suggest-prompt';
            el.className = 'prompt-card';
            el.innerHTML = `
                <div>You keep choosing <strong>${escapeHtml(languageName(s.locale))}</strong> ${kind}. Make it your default ${kind} language?</div>
                <div class="button-row">
                    <button class="header-btn primary" data-act="accept">Yes, set default</button>
                    <button class="header-btn" data-act="dismiss">Not now</button>
                    <button class="header-btn" data-act="decline">Don't ask again</button>
                </div>`;
            const send = async (act) => {
                el.remove();
                try {
                    await fetch(`/api/v1/language-prefs/${act}`, {
                        method: 'POST', headers: { 'Content-Type': 'application/json' },
                        body: JSON.stringify({ category: s.category, locale: s.locale })
                    });
                    if (act === 'accept') {
                        await fetchConfig().catch(() => {});
                        // Make the background change visible: if Settings is open, re-render so the
                        // Default Audio/Subtitle dropdown reflects the new value live (not silently).
                        if (currentPage === 'settings') renderSettingsTab();
                        showToast(`${s.locale} is now your default ${kind}`, 'success');
                    }
                } catch (e) { /* non-fatal */ }
            };
            el.querySelector('[data-act="accept"]').onclick = () => send('accept');
            el.querySelector('[data-act="dismiss"]').onclick = () => send('dismiss');
            el.querySelector('[data-act="decline"]').onclick = () => send('decline');
            document.body.appendChild(el);
        }

        async function showFeaturedMusic() {
            if (!addDownloadSelectedSeries) return;
            try {
                const res = await fetch(`/api/v1/music/featured/${encodeURIComponent(addDownloadSelectedSeries.id)}`);
                if (!res.ok) throw new Error('Failed to fetch');
                const videos = await res.json();
                
                if (!videos || videos.length === 0) {
                    showToast('No featured music videos found for this series', 'info');
                    return;
                }
                
                const modalTitle = document.getElementById('modal-title');
                const modalBody = document.getElementById('modal-body');
                const modalFooter = document.getElementById('modal-footer');
                const modalEl = document.getElementById('modal');
                if (modalTitle) modalTitle.textContent = 'Featured Music Videos';
                if (modalBody) modalBody.innerHTML = `
                    <div class="row-list">
                        ${videos.map(video => {
                            const thumb = video.images?.thumbnail?.[0]?.[0]?.source || video.images?.thumbnail?.[0]?.source;
                            return `
                            <div class="row-item">
                                <div class="row-thumb">${artwork(thumb, 'music')}</div>
                                <div class="row-text">
                                    <div class="row-title">${escapeHtml(video.title || 'Unknown')}</div>
                                    <div class="hint">${escapeHtml(video.episode_type || 'Music Video')}</div>
                                </div>
                                <button class="header-btn" onclick="addMusicVideoToQueue('${escapeJsString(video.id)}', '${escapeJsString(video.title || '')}')">${icon('plus')} Add</button>
                            </div>
                        `}).join('')}
                    </div>
                `;
                if (modalFooter) modalFooter.innerHTML = `
                    <button class="header-btn" onclick="closeModal()">Close</button>
                `;
                if (modalEl) modalEl.classList.add('active');
            } catch (e) {
                showToast('Failed to load featured music videos', 'error');
            }
        }
        
        async function addMusicVideoToQueue(videoId, title) {
            try {
                const res = await sendDownloadRequest({
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({
                        episodeId: videoId,
                        isMusicVideo: true,
                        title: title || 'Music Video',
                        seriesTitle: 'Music Video',
                        episodeNumber: 1,
                        seasonNumber: 1,
                        locale: 'ja-JP'
                    })
                });
                const admission = await readQueueAdmission(res);
                showToast(admission.added ? 'Added music video to queue' : 'Music video is already in the queue', admission.added ? 'success' : 'info');
            } catch (e) {
                showToast(e.message || 'Failed to submit download request', 'error');
            }
        }

        // ================== CALENDAR ==================
        function renderCalendar(container) {
            const initialDubFilter = CruncharrCalendarRequests.normalizeDubFilter(
                config?.calendar?.dubFilter,
                LANG_OPTIONS);
            container.innerHTML = `
                <div class="page-title">Calendar</div>
                <div class="page-subtitle">Upcoming episode releases</div>
                <div class="calendar-controls">
                    <div class="calendar-week-nav">
                        <button class="btn-icon" onclick="changeWeek(-1)" title="Previous week" aria-label="Previous week">${icon('chevronLeft')}</button>
                        <button class="btn-icon" onclick="changeWeek(1)" title="Next week" aria-label="Next week">${icon('chevronRight')}</button>
                        <span class="calendar-range" id="calendar-range"></span>
                    </div>
                    <div class="calendar-center-controls">
                        <select class="form-select" id="calendar-dub-filter" onchange="onCalendarDubFilterChange(this.value)" title="Filter by audio (dub) language" aria-label="Audio language">
                            <option value="none" ${initialDubFilter === 'none' ? 'selected' : ''}>All languages</option>
                            ${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${initialDubFilter === o.value ? 'selected' : ''}>${o.label}</option>`).join('')}
                        </select>
                        <button class="header-btn" onclick="fetchCalendar(true)">${icon('refresh')} Refresh</button>
                    </div>
                </div>
                <div id="calendar-grid">
                    <div class="loading"><div class="spinner"></div>Loading calendar...</div>
                </div>
            `;
            fetchCalendar();
        }

        // Collapse per-language duplicates of the same episode into one entry whose
        // audioLocales lists every dub it ships in (used for the "All Languages" view).
        const CAL_LOCALE_ORDER = ['ja-JP'];
        const CAL_GENERIC_SERIES_LABEL = /^(?:specials?|season\s+\d+(?:\s*\([^)]*\))?)$/i;

        function isGenericCalendarSeriesLabel(value) {
            return CAL_GENERIC_SERIES_LABEL.test((value || '').trim());
        }

        // "Episode 2", the label itself for specials such as "SP1", or nothing for placeholders ("...").
        function episodeNumberLabel(number) {
            const text = String(number ?? '').trim();
            if (!/[\p{L}\p{N}]/u.test(text)) return '';
            return /^\d/.test(text) ? `Episode ${text}` : text;
        }

        // Calendar card line: "Episode 2 · Death Games and Demons". Upcoming cards carry the series
        // name as their title, and some titles repeat the number ("Episode 4: A Knight's Duty").
        function calendarEpisodeLine(episode) {
            const number = episodeNumberLabel(episode.episodeNumber);
            const raw = String(episode.title || '').trim();
            const title = raw === episode.seriesTitle ? '' : raw.replace(/^episode\s+[\d.]+\s*:?\s*/i, '');
            return [number, title].filter(Boolean).join(' · ');
        }

        // Add Download row: "Sasaki and Peeps · Season 2 · Episode 2 · 23:40". The season title
        // often already includes the show's name, so the show is only added when it is not.
        function addDownloadEpisodeMeta(episode) {
            const show = String(episode.seriesTitle || '').trim();
            const season = String(episode.seasonTitle || '').trim();
            const seasonNamesShow = show && season.toLowerCase().includes(show.toLowerCase());
            return [seasonNamesShow ? '' : show, season, episodeNumberLabel(episode.episodeNum), episode.time]
                .filter(Boolean).join(' · ');
        }

        function findMatchingLocale(locales, requested) {
            const normalized = String(requested || '').toLowerCase();
            return (locales || []).find(locale => String(locale || '').toLowerCase() === normalized) || '';
        }

        function chooseCalendarDub(isAllLanguages, dubFilter, episodeLocales, preferredAudio) {
            if (!isAllLanguages && dubFilter && dubFilter !== 'none') {
                return findMatchingLocale(episodeLocales, dubFilter) || dubFilter;
            }
            return findMatchingLocale(episodeLocales, preferredAudio) || episodeLocales[0] || '';
        }

        async function resolveCalendarSeriesTitle(seriesId, audioLocale, signal) {
            if (!seriesId) return '';
            if (calendarSeriesTitleCache.has(seriesId)) {
                return calendarSeriesTitleCache.get(seriesId);
            }

            try {
                const dubQuery = audioLocale ? `?dubLang=${encodeURIComponent(audioLocale)}` : '';
                const res = await fetch(`/api/v1/series/${encodeURIComponent(seriesId)}/list${dubQuery}`, { signal });
                if (!res.ok) return '';
                const data = await res.json();
                const title = (data?.list || []).find(item => item?.seriesTitle)?.seriesTitle || '';
                if (title) calendarSeriesTitleCache.set(seriesId, title);
                return title;
            } catch (e) {
                return '';
            }
        }

        async function enrichCalendarSeriesTitles(days, signal) {
            const episodes = (days || []).flatMap(day => day.episodes || []);
            const candidates = new Map();

            for (const ep of episodes) {
                if (ep.seriesId && isGenericCalendarSeriesLabel(ep.seriesTitle) && !candidates.has(ep.seriesId)) {
                    candidates.set(ep.seriesId, ep);
                }
            }

            const resolvedTitles = new Map(await Promise.all(
                Array.from(candidates, async ([seriesId, ep]) => [
                    seriesId,
                    await resolveCalendarSeriesTitle(seriesId, ep.audioLocale, signal)
                ])
            ));

            return resolvedTitles;
        }

        function consolidateCalendarEpisodes(episodes) {
            const groups = new Map();
            const order = [];
            for (const ep of episodes) {
                const key = `${ep.seriesId || ep.seriesTitle || ep.seasonName || ''}|${ep.episodeNumber || ''}`;
                if (!groups.has(key)) {
                    // Clone so we don't mutate the source; start the locale list
                    const base = Object.assign({}, ep);
                    base.audioLocales = [];
                    groups.set(key, base);
                    order.push(key);
                }
                const g = groups.get(key);
                if (ep.audioLocale && !g.audioLocales.includes(ep.audioLocale)) {
                    g.audioLocales.push(ep.audioLocale);
                }
                // Prefer a thumbnail/airDate from any variant that has one
                if (!g.thumbnailUrl && ep.thumbnailUrl) g.thumbnailUrl = ep.thumbnailUrl;
                if (ep.isInHistory) { g.isInHistory = true; g.showHistoryMark = ep.showHistoryMark; g.historyDownloadState = ep.historyDownloadState; }
            }
            for (const g of groups.values()) {
                g.audioLocales.sort((a, b) => {
                    const ia = CAL_LOCALE_ORDER.indexOf(a), ib = CAL_LOCALE_ORDER.indexOf(b);
                    if (ia !== -1 || ib !== -1) return (ia === -1 ? 99 : ia) - (ib === -1 ? 99 : ib);
                    return a.localeCompare(b);
                });
            }
            return order.map(k => groups.get(k));
        }

        function findCalendarEpisodeTarget(episodeId, episodeList, seriesData) {
            const requestedId = String(episodeId || '').toLowerCase();
            if (!requestedId) return null;

            for (const episode of episodeList || []) {
                const episodeData = seriesData?.[episode.e];
                const matches = (episodeData?.variants || []).some(variant => {
                    const item = variant?.item || {};
                    // Calendar carries a concrete dub guid. The series-list item keeps its
                    // canonical guid at item.id and exposes concrete dub guids in the freshly
                    // fetched versions array. This only locates the logical episode; versions
                    // are never posted to the queue.
                    const candidateIds = [item.id, item.guid];
                    (item.versions || []).forEach(version => {
                        candidateIds.push(version?.guid, version?.mediaGuid, version?.media_guid);
                    });
                    return candidateIds.some(id => String(id || '').toLowerCase() === requestedId);
                });
                if (matches) return { episodeKey: episode.e, seasonId: episode.id };
            }

            return null;
        }

        function openCalendarEpisode(seriesId, episodeId, audioLocale = '') {
            if (!seriesId || !episodeId) return;
            selectBrowseResult(seriesId, { episodeId, audioLocale });
        }

        async function onCalendarDubFilterChange(dubFilter) {
            const normalizedFilter = CruncharrCalendarRequests.normalizeDubFilter(dubFilter, LANG_OPTIONS);
            if (!config.calendar) config.calendar = {};
            config.calendar.dubFilter = normalizedFilter;

            // Refresh immediately. Persisting the selection must not leave an older request free
            // to repaint the grid while the settings request is in flight.
            const refreshPromise = fetchCalendar();
            try {
                const response = await fetch('/api/v1/config', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ calendar: { dubFilter: normalizedFilter } })
                });
                if (!response.ok) throw new Error(`HTTP ${response.status}`);
            } catch (e) {
                console.warn('Failed to save calendar dub filter:', e);
            }
            await refreshPromise;
        }

        function changeWeek(offset) {
            calendarWeekOffset += offset;
            fetchCalendar();
        }

        async function fetchCalendar(forceUpdate = false) {
            const calendarRequest = calendarRequestGate.begin();
            try {
                // Compute Monday of target week
                // dayOfWeek: 0=Sun, 1=Mon, ..., 6=Sat
                // Days since Monday: Mon=0, Tue=1, ..., Sun=6
                const now = new Date();
                const dayOfWeek = now.getDay();
                const daysSinceMonday = dayOfWeek === 0 ? 6 : dayOfWeek - 1;
                const monday = new Date(now);
                monday.setDate(now.getDate() - daysSinceMonday + (calendarWeekOffset * 7));

                const filterSel = document.getElementById('calendar-dub-filter');
                const dubFilter = CruncharrCalendarRequests.normalizeDubFilter(
                    filterSel ? filterSel.value : config?.calendar?.dubFilter,
                    LANG_OPTIONS);
                if (filterSel && filterSel.value !== dubFilter) filterSel.value = dubFilter;
                const metaLang = config?.history?.lang || 'en-US';

                // Custom (API-based) calendar: reliable per-episode audio locale, so the
                // dub filter actually works. The backend builds the 7 days ending at the
                // given date, so pass the Sunday of the displayed week.
                const sunday = new Date(monday);
                sunday.setDate(monday.getDate() + 6);
                const range = document.getElementById('calendar-range');
                if (range) range.textContent = `${shortDate(monday)} – ${shortDate(sunday)}`;
                const sundayStr = `${sunday.getFullYear()}-${String(sunday.getMonth() + 1).padStart(2, '0')}-${String(sunday.getDate()).padStart(2, '0')}`;

                const res = await fetch(`/api/v1/calendar/custom?date=${sundayStr}&language=${encodeURIComponent(metaLang)}&dubFilter=${encodeURIComponent(dubFilter)}${forceUpdate ? '&forceUpdate=true' : ''}`, {
                    signal: AbortSignal.any([calendarRequest.signal, AbortSignal.timeout(35000)])
                });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const data = await res.json();
                if (!calendarRequestGate.isCurrent(calendarRequest)) return;
                const grid = document.getElementById('calendar-grid');
                if (!grid) return;
                if (!data.days || data.days.length === 0) {
                    grid.innerHTML = emptyState('calendar', 'No calendar data');
                    return;
                }

                const dayNames = ['Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'];
                // "All Languages" -> collapse the per-language duplicates of the same
                // episode into one card listing every audio locale it ships in. A specific
                // language is already filtered server-side, so render those as-is.
                const isAllLangs = !dubFilter || dubFilter === 'none';
                grid.className = 'calendar-grid';
                grid.innerHTML = data.days.map((day, idx) => {
                    const date = day.date ? new Date(day.date) : null;
                    const dayName = day.dayName || (date && !isNaN(date.getTime()) ? dayNames[date.getDay()] : 'Day');
                    const dateDisplay = date ? shortDate(date) : '';
                    const dayEpisodes = isAllLangs ? consolidateCalendarEpisodes(day.episodes || []) : (day.episodes || []);
                    const isToday = date?.toDateString() === new Date().toDateString();
                    return `
                        <div class="calendar-day ${isToday ? 'today' : ''}">
                            <div class="calendar-day-header">
                                <div class="calendar-day-name">${escapeHtml(dayName)}</div>
                                <div class="calendar-day-date">${dateDisplay}</div>
                            </div>
                            <div class="calendar-day-content">
                                ${dayEpisodes.length > 0 ? dayEpisodes.map(ep => {
                                    const epDate = ep.airDate ? new Date(ep.airDate) : null;
                                    const timeDisplay = epDate && !isNaN(epDate.getTime()) ? epDate.toLocaleTimeString([], {hour: '2-digit', minute:'2-digit'}) : '';
                                    const historyMark = ep.isInHistory && ep.showHistoryMark
                                        ? `<span class="calendar-history-mark mark-${(ep.historyDownloadState || 'none').toLowerCase()}" title="${
                                            ep.historyDownloadState === 'Downloaded' ? 'Downloaded'
                                            : ep.historyDownloadState === 'PartlyDownloaded' ? 'Partly downloaded'
                                            : ep.historyDownloadState === 'NotDownloaded' ? 'Not downloaded' : ''}"></span>`
                                        : '';
                                    // Choose the dub to request: in a consolidated (all-languages)
                                    // card prefer the user's default audio if the episode offers it,
                                    // else the first available locale; a language-filtered card has a
                                    // single audioLocale. Guarantees a locale that EXISTS for this
                                    // episode so the backend can resolve it (no mux/transcode failure).
                                    const epLocales = (ep.audioLocales && ep.audioLocales.length) ? ep.audioLocales : (ep.audioLocale ? [ep.audioLocale] : []);
                                    const preferredAudio = config?.download?.defaultAudio || authStatus?.preferredAudioLanguage || '';
                                    const chosenDub = chooseCalendarDub(isAllLangs, dubFilter, epLocales, preferredAudio);
                                    const canOpenEpisode = ep.hasAired && !ep.isUpcoming && ep.id && ep.seriesId;
                                    const thumbContents = artwork(ep.thumbnailUrl);
                                    const episodeThumb = canOpenEpisode
                                        ? `<button type="button"
                                                class="calendar-episode-thumb calendar-episode-open"
                                                onclick="openCalendarEpisode('${escapeJsString(ep.seriesId)}', '${escapeJsString(ep.id)}', '${escapeJsString(chosenDub)}')"
                                                aria-label="Open ${escapeHtmlAttribute(ep.seriesTitle || ep.seasonName || 'series')} episode ${escapeHtmlAttribute(ep.episodeNumber || '')} in Add Download"
                                                title="Open series and select this episode">
                                                ${thumbContents}
                                           </button>`
                                        : `<div class="calendar-episode-thumb ${ep.isUpcoming ? 'poster' : ''}">${thumbContents}</div>`;
                                    return `
                                    <div class="calendar-episode ${ep.isUpcoming ? 'upcoming' : ''}">
                                        ${episodeThumb}
                                        <div class="calendar-episode-body">
                                            <div class="calendar-episode-time">
                                                ${historyMark}
                                                <span>${timeDisplay}</span>
                                                ${ep.isPremiere ? '<span class="badge badge-new">Premiere</span>' : ''}
                                                ${ep.isUpcoming ? '<span class="badge">Upcoming</span>' : ''}
                                                ${ep.isPremiumOnly && !ep.isUpcoming && !authStatus?.hasPremium ? '<span class="badge badge-premium">Premium</span>' : ''}
                                            </div>
                                            <div class="calendar-episode-title" data-series-id="${escapeHtml(ep.seriesId || '')}">${escapeHtml(ep.seriesTitle || ep.seasonName || '')}</div>
                                            ${calendarEpisodeLine(ep) ? `<div class="calendar-episode-line" title="${escapeHtmlAttribute(calendarEpisodeLine(ep))}">${escapeHtml(calendarEpisodeLine(ep))}</div>` : ''}
                                            ${ep.seasonName && ep.seasonName !== ep.seriesTitle
                                                ? `<div class="calendar-episode-season" title="${escapeHtmlAttribute(ep.seasonName)}">${escapeHtml(ep.seasonName)}</div>`
                                                : ''}
                                            ${epLocales.length ? `<div class="calendar-episode-langs">${epLocales.map(l => `<span class="cal-lang">${escapeHtml(l)}</span>`).join('')}</div>` : ''}
                                            ${ep.hasAired && !ep.isUpcoming ? `<button class="header-btn small" title="${downloadActionLabel()}" onclick="addEpisodeToQueue('${escapeJsString(ep.id)}', '${escapeJsString(ep.seriesTitle || ep.seasonName || '')}', '${escapeJsString(ep.episodeNumber || '')}', '${escapeJsString(ep.thumbnailUrl || '')}', '${escapeJsString(chosenDub)}')">${icon('download')} ${downloadActionLabel() === 'Request in Sonarr' ? 'Request' : 'Download'}</button>` : ''}
                                        </div>
                                    </div>
                                    `;
                                }).join('') : '<div class="calendar-day-empty">No episodes</div>'}
                            </div>
                        </div>
                    `;
                }).join('');
                // On narrow windows the week scrolls sideways, so start it at today.
                const today = grid.querySelector('.calendar-day.today');
                if (today) grid.scrollLeft = today.offsetLeft - grid.offsetLeft;

                // Optional title lookups must not delay the usable calendar or replace its cards.
                const titles = await enrichCalendarSeriesTitles(data.days,
                    AbortSignal.any([calendarRequest.signal, AbortSignal.timeout(10000)]));
                if (!calendarRequestGate.isCurrent(calendarRequest)) return;
                for (const label of grid.querySelectorAll('.calendar-episode-title[data-series-id]')) {
                    const title = titles.get(label.dataset.seriesId);
                    if (title) label.textContent = title;
                }
            } catch (e) {
                if (e?.name === 'AbortError' || !calendarRequestGate.isCurrent(calendarRequest)) return;
                const grid = document.getElementById('calendar-grid');
                if (grid) {
                    grid.className = '';
                    grid.innerHTML = loadFailure('Failed to load calendar', 'fetchCalendar()');
                }
            } finally {
                calendarRequestGate.finish(calendarRequest);
            }
        }

        async function addEpisodeToQueue(episodeId, seriesTitle = '', episodeNumber = '', thumbnailUrl = '', audioLocale = '') {
            try {
                // Forward the metadata the calendar already has so the queue item shows a
                // real name + thumbnail instead of the "Episode <id>" backend fallback.
                const payload = { episodeId };
                if (seriesTitle) {
                    payload.seriesTitle = seriesTitle;
                    payload.title = episodeNumber ? `${seriesTitle} — E${episodeNumber}` : seriesTitle;
                }
                Object.assign(payload, queueEpisodeIdentity(episodeNumber));
                if (thumbnailUrl) payload.thumbnailUrl = thumbnailUrl;
                // Send the chosen language as selectedDubs (NOT locale/audioLocale). Passing
                // locale pinned the version to the client-provided guid+locale, so if it didn't
                // match the resolved dub the audio track was dropped and mux/transcode failed.
                // As selectedDubs the backend refetches versions and resolves the real per-dub
                // stream — same path as Add Download (add-path invariant).
                if (audioLocale) payload.selectedDubs = [audioLocale];
                const res = await sendDownloadRequest({
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(payload)
                });
                const admission = await readQueueAdmission(res);
                showToast(admission.data?.message || (admission.added ? 'Added to queue' : 'Episode is already in the queue'), admission.added ? 'success' : 'info');
            } catch (e) {
                showToast('Failed to add', 'error');
            }
        }

        // ================== SEASONS ==================
        function renderSeasons(container) {
            container.innerHTML = `
                <div class="page-title">Upcoming Seasons</div>
                <div class="page-subtitle">Upcoming anime episodes and premieres</div>
                <div id="seasons-content">
                    <div class="loading"><div class="spinner"></div>Loading upcoming episodes...</div>
                </div>
            `;
            fetchUpcomingSeasons();
        }

        async function fetchUpcomingSeasons() {
            try {
                const language = (config?.calendar?.language || 'en-us').toLowerCase();
                const res = await fetch(`/api/v1/calendar/upcoming?language=${encodeURIComponent(language)}`);
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const episodes = await res.json();
                renderUpcomingSeasonsContent(episodes || []);
            } catch (e) {
                const el = document.getElementById('seasons-content');
                if (el) el.innerHTML = loadFailure('Failed to load upcoming episodes', 'fetchUpcomingSeasons()');
            }
        }

        function renderUpcomingSeasonsContent(episodes) {
            const content = document.getElementById('seasons-content');
            if (!episodes || episodes.length === 0) {
                content.innerHTML = emptyState('search', 'No upcoming episodes found');
                return;
            }

            // Group by series
            const seriesMap = new Map();
            for (const ep of episodes) {
                const seriesId = ep.seriesId || ep.id;
                if (!seriesMap.has(seriesId)) {
                    seriesMap.set(seriesId, {
                        seriesId: seriesId,
                        seriesTitle: ep.seriesTitle || 'Unknown',
                        thumbnailUrl: ep.thumbnailUrl,
                        episodes: []
                    });
                }
                seriesMap.get(seriesId).episodes.push(ep);
            }

            const seriesList = Array.from(seriesMap.values());

            content.innerHTML = `
                <div class="history-poster-grid">
                    ${seriesList.map(series => posterCard({
                        title: series.seriesTitle,
                        imageUrl: series.thumbnailUrl,
                        onclick: `showSeriesEpisodesModal('${escapeJsString(series.seriesId)}', '${escapeJsString(series.seriesTitle)}')`,
                        flag: series.episodes.some(e => e.isPremiere) ? 'Premiere' : '',
                        library: libraryIndicator(series),
                        lines: [countLabel(series.episodes.length, 'upcoming episode')],
                        nextAir: airTimeLabel(series.episodes[0].airDate) || 'Air date unknown'
                    })).join('')}
                </div>`;
        }

        // ================== BROWSE ==================
        function renderBrowse(container) {
            container.innerHTML = `
                <div class="page-title">Browse All Series</div>
                <div class="page-subtitle">Crunchyroll’s catalog for your region, including titles with no episodes currently listed</div>
                <div class="browse-filter-bar">
                    <label class="browse-filter-label">Dub language
                        <select class="form-select" id="browse-dub-filter" onchange="onBrowseDubFilterChange(this.value)">
                            <option value="">All languages</option>
                            ${LANG_OPTIONS.map(o=>`<option value="${escapeHtmlAttribute(o.value)}" ${browseDubFilter===o.value?'selected':''}>${escapeHtml(o.label)}</option>`).join('')}
                        </select>
                    </label>
                    <div class="season-tabs" id="browse-rating-btns" role="group" aria-label="Maturity rating"></div>
                    <label class="toggle-switch">
                        <input type="checkbox" id="browse-hide-library" ${browseHideLibrary ? 'checked' : ''} onchange="browseHideLibrary=this.checked;renderBrowseFiltered()">
                        <span class="toggle-slider"></span>
                        Hide series in Sonarr
                    </label>
                </div>
                <div class="result-line">
                    <span id="browse-count"></span>
                    <span id="browse-library-status" role="status"></span>
                </div>
                <div id="browse-content">
                    <div class="loading"><div class="spinner"></div>Loading series...</div>
                </div>
            `;
            if (browseCatalogLoaded) renderBrowseFiltered();
            fetchAllSeries();
            loadSonarrLibrary();
        }

        function scheduleBrowsePrefetch() {
            const prefetch = () => { loadAllBrowseSeries().catch(() => {}); loadSonarrLibrary(); };
            if (typeof window.requestIdleCallback === 'function') {
                window.requestIdleCallback(prefetch, { timeout: 2000 });
            } else {
                setTimeout(prefetch, 1000);
            }
        }

        // The one Sonarr label used on posters, search results and episode rows. The dot is green
        // only when Sonarr already has files.
        function sonarrBadge(label, detail = '', hasFiles = false) {
            return `<span class="library-badge" ${detail ? `title="${escapeHtmlAttribute(detail)}"` : ''}><span class="status-dot ${hasFiles ? 'ok' : ''}"></span>${label}</span>`;
        }

        function libraryBadge(series) {
            const match = CruncharrLibrary.findSeries(sonarrLibraryIndex, series);
            if (!match && sonarrLibraryPending.has(series.id || series.seriesId))
                return sonarrBadge(sonarrLibraryInProgress ? 'Checking Sonarr…' : 'Sonarr match unverified');
            if (!match) return '';
            const files = match.episodeFileCount;
            const detail = files == null ? 'Series is tracked in Sonarr. Open to check episodes.'
                : files === 0 ? 'Tracked in Sonarr; no episode files yet.'
                : `${countLabel(files, 'episode file')} in Sonarr. Open the series to check for missing episodes and languages.`;
            return sonarrBadge(files === 0 ? 'Tracked in Sonarr' : 'In Sonarr', detail, files > 0);
        }

        function libraryIndicator(series) {
            return `<span class="library-indicator" data-library-id="${escapeHtmlAttribute(series.id || series.seriesId || '')}" data-library-title="${escapeHtmlAttribute(series.title || series.seriesTitle || '')}">${libraryBadge(series)}</span>`;
        }

        function updateLibraryIndicators() {
            document.querySelectorAll('[data-library-id]').forEach(element => {
                element.innerHTML = libraryBadge({id: element.dataset.libraryId, title: element.dataset.libraryTitle});
            });
            const status = document.getElementById('browse-library-status');
            if (status) status.textContent = sonarrLibraryInProgress ? 'Checking alternate Sonarr titles…'
                : sonarrLibraryError ? (sonarrLibraryIndex ? 'Some Sonarr titles could not be verified; keeping known matches' : 'Sonarr library status unavailable') : '';
            if (status && browseHideLibrary && sonarrLibraryPending.size)
                status.textContent += ` ${sonarrLibraryPending.size} unverified series excluded while this filter is on.`;
            const filter = document.getElementById('browse-hide-library');
            if (filter) filter.disabled = !sonarrLibraryIndex;
        }

        async function loadSonarrLibrary() {
            if (sonarrLibraryCheckedAt && Date.now() - sonarrLibraryCheckedAt < 60000) { updateLibraryIndicators(); return; }
            if (sonarrLibraryPromise) return sonarrLibraryPromise;
            clearTimeout(sonarrLibraryRefreshTimer);
            const libraryStatus = document.getElementById('browse-library-status');
            if (libraryStatus) libraryStatus.textContent = 'Checking Sonarr library…';
            sonarrLibraryPromise = (async () => {
                try {
                    const response = await fetch('/api/v1/library/sonarr?background=true');
                    if (!response.ok) throw new Error(`HTTP ${response.status}`);
                    const data = await response.json();
                    sonarrLibraryIndex = data.enabled ? CruncharrLibrary.createIndex(data.series) : null;
                    sonarrLibraryInProgress = !!data.matchingInProgress;
                    sonarrLibraryPending = new Set(data.pendingSeriesIds || []);
                    sonarrLibraryError = !!data.matchingUnavailable;
                } catch (e) {
                    sonarrLibraryError = true;
                } finally {
                    sonarrLibraryCheckedAt = Date.now();
                    sonarrLibraryPromise = null;
                    if (currentPage === 'browse' && browseHideLibrary) renderBrowseFiltered(true);
                    updateLibraryIndicators();
                    if (sonarrLibraryInProgress) sonarrLibraryRefreshTimer = setTimeout(() => {
                        sonarrLibraryCheckedAt = 0;
                        void loadSonarrLibrary();
                    }, 2000);
                }
            })();
            return sonarrLibraryPromise;
        }

        function compactBrowseSeries(data) {
            return (data || [])
                .filter(series => series && series.id)
                .map(series => ({
                    id: series.id,
                    title: series.title,
                    description: series.description,
                    contentType: series.contentType,
                    coverArtUrl: series.coverArtUrl,
                    thumbnailUrl: series.thumbnailUrl,
                    episodeCount: series.episodeCount,
                    audioLocales: Array.isArray(series.audioLocales) ? series.audioLocales : [],
                    maturityRatings: Array.isArray(series.maturityRatings) ? series.maturityRatings : []
                }));
        }

        function restoreBrowseCatalog() {
            const cached = readSessionStorage(BROWSE_CACHE_KEY);
            if (!cached) return false;
            try {
                const parsed = JSON.parse(cached);
                const cachedAt = Number(parsed?.cachedAt);
                if (!Number.isFinite(cachedAt) || Date.now() - cachedAt > BROWSE_CACHE_TTL_MS ||
                    !Array.isArray(parsed?.series) || parsed.series.length === 0) {
                    removeSessionStorage(BROWSE_CACHE_KEY);
                    return false;
                }
                allBrowseSeries = compactBrowseSeries(parsed.series);
                browseCatalogLoaded = true;
                browseCatalogFetchedAt = cachedAt;
                return true;
            } catch (e) {
                removeSessionStorage(BROWSE_CACHE_KEY);
                return false;
            }
        }

        async function loadAllBrowseSeries() {
            if (browseCatalogLoaded && Date.now() - browseCatalogFetchedAt < BROWSE_CACHE_TTL_MS) return allBrowseSeries;
            if (restoreBrowseCatalog()) return allBrowseSeries;
            if (!browseSeriesPromise) {
                browseSeriesPromise = (async () => {
                    const res = await fetch('/api/v1/series/all', { signal: AbortSignal.timeout(50000) });
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const data = await res.json();
                    if (!Array.isArray(data) || data.length === 0) throw new Error('Catalog is empty. Please retry.');
                    allBrowseSeries = compactBrowseSeries(data);
                    browseCatalogLoaded = true;
                    browseCatalogFetchedAt = Date.now();
                    writeSessionStorage(BROWSE_CACHE_KEY, JSON.stringify({
                        cachedAt: browseCatalogFetchedAt,
                        series: allBrowseSeries
                    }));
                    return allBrowseSeries;
                })();
            }

            try {
                return await browseSeriesPromise;
            } finally {
                browseSeriesPromise = null;
            }
        }

        async function fetchAllSeries() {
            try {
                await loadAllBrowseSeries();
                if (currentPage === 'browse') renderBrowseFiltered();
            } catch (e) {
                if (currentPage !== 'browse') return;
                const content = document.getElementById('browse-content');
                if (content) content.innerHTML = loadFailure('Failed to load series', 'fetchAllSeries()');
            }
        }

        function onBrowseDubFilterChange(value) {
            browseDubFilter = value || '';
            renderBrowseFiltered();
        }

        // --- Browse rating filter ---
        // Maturity ratings ordered youngest -> oldest, spanning BOTH the US TV Parental
        // Guidelines (TV-Y..TV-MA) and MPAA film ratings (G..NC-17) — Crunchyroll's catalog
        // mixes them (e.g. PG-13 and R alongside TV-14/TV-MA). Codes not listed sort last.
        const RATING_ORDER = ['TV-Y','TV-Y7','G','TV-G','PG','TV-PG','PG-13','TV-14','TV-MA','R','NC-17','X'];
        const ratingRank = code => { const i = RATING_ORDER.indexOf(code); return i === -1 ? RATING_ORDER.length : i; };
        function seriesMatchesRating(s, selected) {
            const codes = Array.isArray(s.maturityRatings) ? s.maturityRatings : [];
            return codes.some(code => selected.has(String(code).toUpperCase()));
        }
        function onBrowseRatingToggle(code) {
            if (browseRatingFilter.has(code)) browseRatingFilter.delete(code);
            else browseRatingFilter.add(code);
            renderBrowseFiltered();
        }
        function clearBrowseRating() {
            browseRatingFilter.clear();
            renderBrowseFiltered();
        }
        // Show ONLY ratings actually present in the loaded library, ordered youngest -> oldest
        // by ratingRank (covers both TV and MPAA codes). A rating with zero matching series
        // is omitted so it never shows an empty filter.
        function buildRatingButtons() {
            const box = document.getElementById('browse-rating-btns');
            if (!box) return;
            const present = new Set();
            allBrowseSeries.forEach(s => (Array.isArray(s.maturityRatings) ? s.maturityRatings : [])
                .forEach(c => { if (c) present.add(String(c).toUpperCase()); }));
            const codes = [...present].sort((a, b) => ratingRank(a) - ratingRank(b) || a.localeCompare(b));
            const btn = code =>
                `<button class="season-tab ${browseRatingFilter.has(code) ? 'active' : ''}" aria-pressed="${browseRatingFilter.has(code)}" onclick="onBrowseRatingToggle('${escapeJsString(code)}')">${escapeHtml(code)}</button>`;
            const clearBtn = browseRatingFilter.size
                ? `<button class="season-tab" onclick="clearBrowseRating()">${icon('x')} Clear</button>` : '';
            box.innerHTML = codes.map(btn).join('') + clearBtn;
        }

        // Apply the current dub-language + rating filters to the cached series list and render.
        function renderBrowseFiltered(preservePosition = false) {
            buildRatingButtons();
            let list = allBrowseSeries;
            if (browseHideLibrary && sonarrLibraryIndex) list = list.filter(series =>
                !CruncharrLibrary.findSeries(sonarrLibraryIndex, series) && !sonarrLibraryPending.has(series.id));
            if (browseDubFilter) {
                list = list.filter(s => Array.isArray(s.audioLocales) && s.audioLocales.includes(browseDubFilter));
            }
            if (browseRatingFilter.size) {
                list = list.filter(s => seriesMatchesRating(s, browseRatingFilter));
            }
            const count = document.getElementById('browse-count');
            if (count) count.textContent = `${list.length} of ${allBrowseSeries.length} series`;
            if (preservePosition && list.length === browseFilteredSeries.length &&
                list.every((series, i) => series.id === browseFilteredSeries[i].id)) return;
            const pageContent = document.getElementById('content');
            const scrollTop = preservePosition ? (pageContent?.scrollTop || 0) : 0;
            const initialCount = preservePosition ? Math.max(browseRenderedCount, BROWSE_RENDER_BATCH_SIZE) : BROWSE_RENDER_BATCH_SIZE;
            browseFilteredSeries = list;
            browseRenderedCount = 0;
            renderBrowseContent(list, initialCount);
            if (pageContent) pageContent.scrollTop = scrollTop;
            updateLibraryIndicators();
        }

        function disconnectBrowseLoadMoreObserver() {
            if (browseLoadMoreObserver) {
                browseLoadMoreObserver.disconnect();
                browseLoadMoreObserver = null;
            }
        }

        function renderBrowseCards(series) {
            return series.map(s => {
                const isMovie = s.contentType === 'movie_listing';
                return posterCard({
                    title: s.title,
                    imageUrl: s.coverArtUrl || s.thumbnailUrl,
                    onclick: `selectBrowseResult('${escapeJsString(s.id)}')`,
                    isMovie,
                    library: libraryIndicator(s),
                    lines: [isMovie ? 'Movie'
                        : s.episodeCount == null ? 'Episode count unavailable'
                        : s.episodeCount === 0 ? 'No episodes currently listed'
                        : countLabel(s.episodeCount, 'episode')]
                });
            }).join('');
        }

        function renderNextBrowseBatch() {
            const grid = document.querySelector('#browse-content .history-poster-grid');
            const sentinel = document.getElementById('browse-load-more');
            if (!grid || !sentinel) {
                disconnectBrowseLoadMoreObserver();
                return;
            }

            const nextEnd = Math.min(browseRenderedCount + BROWSE_RENDER_BATCH_SIZE, browseFilteredSeries.length);
            const nextSeries = browseFilteredSeries.slice(browseRenderedCount, nextEnd);
            if (nextSeries.length > 0) {
                grid.insertAdjacentHTML('beforeend', renderBrowseCards(nextSeries));
                browseRenderedCount = nextEnd;
            }

            if (browseRenderedCount >= browseFilteredSeries.length) {
                disconnectBrowseLoadMoreObserver();
                sentinel.remove();
                return;
            }

            const button = sentinel.querySelector('button');
            if (button) {
                button.textContent = `Load more (${browseFilteredSeries.length - browseRenderedCount} remaining)`;
            }
        }

        function observeMoreBrowseSeries() {
            disconnectBrowseLoadMoreObserver();
            const sentinel = document.getElementById('browse-load-more');
            if (!sentinel || browseRenderedCount >= browseFilteredSeries.length) return;
            if (typeof window.IntersectionObserver !== 'function') return;

            browseLoadMoreObserver = new IntersectionObserver(entries => {
                if (entries.some(entry => entry.isIntersecting)) renderNextBrowseBatch();
            }, {
                root: document.getElementById('content'),
                rootMargin: '600px 0px'
            });
            browseLoadMoreObserver.observe(sentinel);
        }

        function renderBrowseContent(series, initialCount = BROWSE_RENDER_BATCH_SIZE) {
            disconnectBrowseLoadMoreObserver();
            const content = document.getElementById('browse-content');
            if (!content) return;
            if (!series || series.length === 0) {
                content.innerHTML = emptyState('search', 'No series found');
                return;
            }

            browseRenderedCount = Math.min(initialCount, series.length);
            content.innerHTML = `
                <div class="history-poster-grid">
                    ${renderBrowseCards(series.slice(0, browseRenderedCount))}
                </div>
                ${browseRenderedCount < series.length ? `
                    <div id="browse-load-more">
                        ${typeof window.IntersectionObserver === 'function'
                            ? '<span class="hint">Loading more series...</span>'
                            : `<button class="header-btn" onclick="renderNextBrowseBatch()">
                                Load more (${series.length - browseRenderedCount} remaining)
                            </button>`}
                    </div>` : ''}
            `;
            observeMoreBrowseSeries();
        }

        async function selectBrowseResult(seriesId, episodeSelection = null) {
            if (await navigateTo('add-download') === false) return;
            const loadGeneration = ++selectBrowseGeneration;
            selectedEpisodes.clear();
            selectedEpisodeDubs.clear();
            addDownloadPreferredAudio = '';
            addDownloadPreferredAudioSource = '';
            selectBrowseResultTimeout = setTimeout(async () => {
                const listContainer = document.getElementById('add-episodes-list');
                if (listContainer) {
                    listContainer.innerHTML = '<div class="loading"><div class="spinner"></div>Loading episodes...</div>';
                }
                try {
                    if (loadGeneration !== selectBrowseGeneration) return;
                    const dubLangs = [...(config?.download?.dubLanguages || ['ja-JP'])];
                    if (episodeSelection?.audioLocale && !findMatchingLocale(dubLangs, episodeSelection.audioLocale)) {
                        dubLangs.push(episodeSelection.audioLocale);
                    }
                    const dubLangParam = dubLangs.map(l => `dubLang=${encodeURIComponent(l)}`).join('&');
                    const res = await fetch(`/api/v1/series/${encodeURIComponent(seriesId)}/list?${dubLangParam}`);
                    if (loadGeneration !== selectBrowseGeneration) return;
                    if (res.status === 404) {
                        showToast('No episodes are available for this series', 'info');
                        if (listContainer) {
                            listContainer.innerHTML = emptyState('info', 'No episodes available', 'This Crunchyroll catalog entry has no episodes available for your account or region.');
                        }
                        return;
                    }
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const result = await res.json();
                    if (loadGeneration !== selectBrowseGeneration) return;
                    
                    if (!result || !result.list) {
                        showToast('No episodes found for this series', 'error');
                        if (listContainer) listContainer.innerHTML = emptyState('info', 'No episodes found');
                        return;
                    }
                    
                    addDownloadEpisodeList = result.list || [];
                    addDownloadSeriesData = result.data || {};
                    // onSeasonChange and showFeaturedMusic require a selected series -
                    // without this the episode list never renders when coming from Browse
                    const browseTitle = addDownloadEpisodeList[0]?.seasonTitle || 'Selected Series';
                    addDownloadSelectedSeries = { id: seriesId, title: browseTitle };

                    const scheduleBtn = document.getElementById('series-schedule');
                    if (scheduleBtn) { scheduleBtn.dataset.scheduleSeries = seriesId; scheduleBtn.style.display = ''; updateScheduleButtons(); }
                    const musicBtn = document.getElementById('music-btn');
                    if (musicBtn) musicBtn.style.display = 'inline-flex';
                    
                    const seasonMap = new Map();
                    addDownloadEpisodeList.forEach(ep => {
                        const seasonId = ep.id;
                        if (seasonId && !seasonMap.has(seasonId)) {
                            seasonMap.set(seasonId, {
                                id: seasonId,
                                title: ep.seasonTitle || 'Untitled season',
                                number: ep.season,
                                edition: ep.edition
                            });
                        }
                    });
                    const seasons = Array.from(seasonMap.values());
                    const calendarTarget = episodeSelection
                        ? findCalendarEpisodeTarget(episodeSelection.episodeId, addDownloadEpisodeList, addDownloadSeriesData)
                        : null;
                    
                    // Pre-select preferred audio only (see renderAddEpisodesMultiDub init above).
                    await refreshAuthStatus(() => loadGeneration === selectBrowseGeneration); // reflect website-side language change without re-login
                    if (loadGeneration !== selectBrowseGeneration) return;
                    const preferredAudio = episodeSelection?.audioLocale || authStatus?.preferredAudioLanguage || config?.download?.defaultAudio || 'ja-JP';
                    addDownloadPreferredAudio = preferredAudio;
                    addDownloadPreferredAudioSource = episodeSelection?.audioLocale ? 'Calendar filter' : '';
                    addDownloadEpisodeList.forEach(ep => {
                        const epKey = ep.e;
                        const epData = addDownloadSeriesData[epKey];
                        if (epData && epData.variants) {
                            const availableDubs = epData.variants.map(v => v.lang?.crLocale || v.item?.audioLocale).filter(Boolean);
                            const selected = new Set();
                            const availablePreferred = findMatchingLocale(availableDubs, preferredAudio);
                            if (availablePreferred) selected.add(availablePreferred);
                            else if (!episodeSelection && availableDubs.length > 0) selected.add(availableDubs[0]);
                            if (selected.size > 0) {
                                selectedEpisodeDubs.set(epKey, selected);
                            }
                        }
                    });
                    updateAddDefaultHint(preferredAudio, addDownloadPreferredAudioSource);

                    const dropdown = document.getElementById('season-dropdown');
                    if (dropdown) {
                        dropdown.innerHTML = seasons.map(season => `<option value="${escapeHtmlAttribute(season.id)}">${escapeHtml(`Season ${season.number} · ${season.title}${season.edition ? ` — ${season.edition.label}` : ''}`)}</option>`).join('');
                        if (seasons.length > 0) {
                            const initialSeasonId = calendarTarget?.seasonId || seasons[0].id;
                            dropdown.value = initialSeasonId;
                            onSeasonChange(initialSeasonId);
                            if (calendarTarget) {
                                selectedEpisodes.add(calendarTarget.episodeKey);
                                const targetData = addDownloadSeriesData[calendarTarget.episodeKey];
                                const availableDubs = (targetData?.variants || [])
                                    .map(v => v.lang?.crLocale || v.item?.audioLocale || v.item?.audio_locale)
                                    .filter(Boolean);
                                const requestedLocale = findMatchingLocale(availableDubs, episodeSelection.audioLocale);
                                if (requestedLocale) {
                                    selectedEpisodeDubs.set(calendarTarget.episodeKey, new Set([requestedLocale]));
                                } else if (episodeSelection.audioLocale) {
                                    selectedEpisodeDubs.delete(calendarTarget.episodeKey);
                                    selectedEpisodes.delete(calendarTarget.episodeKey);
                                    showToast(`${languageName(episodeSelection.audioLocale)} audio, selected in the calendar, is not available for this episode`, 'info');
                                }
                                renderAddEpisodesMultiDub(
                                    addDownloadEpisodeList.filter(ep => ep.id === initialSeasonId)
                                );
                                requestAnimationFrame(() => {
                                    const selectedRow = Array.from(document.querySelectorAll('.episode-multi-dub'))
                                        .find(row => row.dataset.episodeKey === calendarTarget.episodeKey);
                                    selectedRow?.scrollIntoView({ block: 'center' });
                                });
                            } else if (episodeSelection) {
                                showToast('Opened series, but could not preselect that calendar episode', 'info');
                            }
                        } else {
                            selectedEpisodes.clear();
                            renderAddEpisodesMultiDub();
                        }
                    }
                } catch (e) {
                    if (loadGeneration !== selectBrowseGeneration) return;
                    console.error('Failed to load series:', e);
                    showToast('Failed to load series episodes', 'error');
                    const listContainer = document.getElementById('add-episodes-list');
                    if (listContainer) {
                        listContainer.innerHTML = loadFailure('Failed to load episodes',
                            `selectBrowseResult('${escapeJsString(seriesId)}', ${escapeHtmlAttribute(JSON.stringify(episodeSelection))})`);
                    }
                }
            }, 100);
        }

        // ================== SEASONAL ==================
        let seasonalSeason = null, seasonalYear = null;
        // Catalog seasons are calendar quarters: Jan-Mar, Apr-Jun, Jul-Sep, Oct-Dec.
        function currentAnimeSeason(date = new Date()) {
            return ['winter', 'spring', 'summer', 'fall'][Math.floor(date.getMonth() / 3)];
        }

        function renderSeasonal(container) {
            if (!seasonalSeason) {
                const now = new Date();
                seasonalSeason = currentAnimeSeason(now);
                seasonalYear = now.getFullYear();
            }
            const seasons = [['winter','Winter'],['spring','Spring'],['summer','Summer'],['fall','Fall']];
            const thisYear = new Date().getFullYear();
            container.innerHTML = `
                <div class="page-title">Seasonal Anime</div>
                <div class="page-subtitle">The season's lineup from AniList, matched to Crunchyroll</div>
                <div class="season-tabs" id="season-tabs">
                    ${seasons.map(([v,l]) => `<button class="season-tab ${seasonalSeason===v?'active':''}" data-season="${v}" onclick="selectSeasonTab('${v}')">${l}</button>`).join('')}
                    <select class="form-select season-year-select" id="season-year-select" aria-label="Year" onchange="selectSeasonYear(this.value)">
                        ${Array.from({length: 6}, (_, i) => { const y = thisYear + 1 - i; return `<option value="${y}" ${y===seasonalYear?'selected':''}>${y}</option>`; }).join('')}
                    </select>
                </div>
                <div id="seasonal-content"></div>
            `;
            fetchSeasonalSeries();
        }

        function selectSeasonTab(s) {
            seasonalSeason = s;
            document.querySelectorAll('#season-tabs .season-tab').forEach(t => t.classList.toggle('active', t.dataset.season === s));
            fetchSeasonalSeries();
        }
        function selectSeasonYear(y) { seasonalYear = parseInt(y, 10); fetchSeasonalSeries(); }

        async function fetchSeasonalSeries() {
            const content = document.getElementById('seasonal-content');
            if (!content || !seasonalSeason || !seasonalYear) return;
            content.innerHTML = '<div class="loading"><div class="spinner"></div>Loading seasonal anime...</div>';

            // Only the latest season/year selection may render; switching aborts the older request.
            const request = seasonalRequestGate.begin();
            try {
                const res = await fetch(`/api/v1/series/seasonal?season=${encodeURIComponent(seasonalSeason)}&year=${encodeURIComponent(seasonalYear)}`, { signal: AbortSignal.any([request.signal, AbortSignal.timeout(40000)]) });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const data = await res.json();
                if (!seasonalRequestGate.isCurrent(request)) return;
                renderSeasonalContent(data || []);
            } catch (e) {
                if (e?.name === 'AbortError' || !seasonalRequestGate.isCurrent(request)) return;
                content.innerHTML = loadFailure('Failed to load seasonal anime', 'fetchSeasonalSeries()');
            } finally {
                seasonalRequestGate.finish(request);
            }
        }

        function renderSeasonalContent(series) {
            const content = document.getElementById('seasonal-content');
            if (!content) return;
            if (!series || series.length === 0) {
                content.innerHTML = emptyState('search', 'No seasonal anime found', 'Try another season or year');
                return;
            }

            content.innerHTML = `
                <div class="result-line">${countLabel(series.length, 'title')}</div>
                <div class="history-poster-grid">
                    ${series.map(s => posterCard({
                        title: s.title,
                        imageUrl: s.coverArtUrl || s.thumbnailUrl,
                        onclick: s.id ? `selectBrowseResult('${escapeJsString(s.id)}')` : '',
                        tooltip: s.id ? '' : 'Crunchyroll page not found',
                        library: libraryIndicator(s),
                        lines: [
                            s.episodeCount ? countLabel(s.episodeCount, 'episode') : s.id ? 'On Crunchyroll' : 'No Crunchyroll page',
                            startDateLabel(s.startDate)
                        ],
                        nextAir: s.nextAirUtc
                            ? `${s.nextEpisodeNumber ? `Ep ${s.nextEpisodeNumber} · ` : ''}${airTimeLabel(s.nextAirUtc)}`
                            : s.nextEpisodeNumber ? `Next: Ep ${s.nextEpisodeNumber}` : ''
                    })).join('')}
                </div>`;
        }

        function startDateLabel(startDate) {
            if (!startDate) return '';
            const date = new Date(`${startDate}T00:00:00`);
            return `${date > new Date() ? 'Starts' : 'Started'} ${shortDate(date)}`;
        }

        function shortDate(value) {
            const date = new Date(value);
            if (isNaN(date.getTime())) return '';
            // The year only matters once the month alone could mean another year.
            const daysAway = Math.abs(date - Date.now()) / 86400000;
            return date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', ...(daysAway > 180 ? { year: 'numeric' } : {}) });
        }

        // "Today 3:30 AM", "Tomorrow 3:30 AM", "Wed 3:30 AM", or the date when it is further away.
        function airTimeLabel(value) {
            const date = new Date(value);
            if (!value || isNaN(date.getTime())) return '';
            const midnight = day => new Date(day.getFullYear(), day.getMonth(), day.getDate());
            const days = Math.round((midnight(date) - midnight(new Date())) / 86400000);
            const day = days === 0 ? 'Today'
                : days === 1 ? 'Tomorrow'
                : days > 1 && days < 7 ? date.toLocaleDateString(undefined, { weekday: 'short' })
                : shortDate(date);
            return `${day} ${date.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`;
        }

        function escapeHtml(text) {
            if (text == null) return '';
            const div = document.createElement('div');
            div.textContent = text;
            return div.innerHTML;
        }

        function escapeHtmlAttribute(text) {
            if (text == null) return '';
            return String(text).replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/'/g, '&#39;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
        }

        function escapeJsString(text) {
            if (text == null) return '';
            // Escape quotes and angle brackets as \uXXXX so the result is safe both inside a JS
            // string AND inside a double-quoted HTML attribute (e.g. inline onclick): no literal
            // quote to close the attribute, and no closing-script-tag breakout.
            return String(text)
                .replace(/\\/g, '\\\\')
                .replace(/'/g, '\\u0027')
                .replace(/"/g, '\\u0022')
                .replace(/`/g, '\\`')
                .replace(/\$\{/g, '\\${')
                .replace(/</g, '\\u003C')
                .replace(/>/g, '\\u003E')
                .replace(/&/g, '\\u0026')
                .replace(/\n/g, '\\n')
                .replace(/\r/g, '\\r');
        }

        function isSafeUrl(url) {
            if (!url) return false;
            return /^(https?:|\/\/|data:image\/)/i.test(url);
        }

        // Route Crunchyroll images through the server-side caching proxy so each image is
        // fetched from CR once and then served from disk + the browser cache. CR image URLs
        // are content-addressed, so a changed image = a new URL = a fresh fetch. Non-CR or
        // local/relative URLs pass through unchanged.
        function crImg(url) {
            if (!url || typeof url !== 'string') return url;
            if (/^https?:\/\/([^/]+\.)?crunchyroll\.com\//i.test(url)) {
                return '/api/v1/images?url=' + encodeURIComponent(url);
            }
            return url;
        }

        const TRANSPARENT_IMAGE = 'data:image/gif;base64,R0lGODlhAQABAAD/ACwAAAAAAQABAAACADs=';

        function imageSourceAttributes(url) {
            const source = crImg(url);
            const protectedProxy = !!readLocalStorage('cruncharrApiKey') && /^\/api\//i.test(source || '');
            return protectedProxy
                ? `src="${TRANSPARENT_IMAGE}" data-auth-src="${escapeHtmlAttribute(source)}"`
                : `src="${escapeHtmlAttribute(source)}"`;
        }

        function setupProtectedImageLoading() {
            const loadImage = async img => {
                if (!img?.dataset?.authSrc || img.dataset.authLoading === 'true') return;
                img.dataset.authLoading = 'true';
                try {
                    const res = await fetch(img.dataset.authSrc);
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const objectUrl = URL.createObjectURL(await res.blob());
                    if (!img.isConnected) {
                        URL.revokeObjectURL(objectUrl);
                        return;
                    }
                    const release = () => URL.revokeObjectURL(objectUrl);
                    img.addEventListener('load', release, { once: true });
                    img.addEventListener('error', release, { once: true });
                    img.removeAttribute('data-auth-src');
                    img.src = objectUrl;
                } catch (e) {
                    img.removeAttribute('data-auth-src');
                    img.dispatchEvent(new Event('error'));
                } finally {
                    delete img.dataset.authLoading;
                }
            };

            const intersection = typeof IntersectionObserver === 'undefined' ? null : new IntersectionObserver(entries => {
                entries.forEach(entry => {
                    if (!entry.isIntersecting) return;
                    intersection.unobserve(entry.target);
                    loadImage(entry.target);
                });
            }, { rootMargin: '240px' });

            const queueImage = img => intersection ? intersection.observe(img) : loadImage(img);
            const scan = root => {
                if (root.nodeType !== Node.ELEMENT_NODE) return;
                if (root.matches?.('img[data-auth-src]')) queueImage(root);
                root.querySelectorAll?.('img[data-auth-src]').forEach(queueImage);
            };
            const unscan = root => {
                if (!intersection || root.nodeType !== Node.ELEMENT_NODE) return;
                if (root.matches?.('img[data-auth-src]')) intersection.unobserve(root);
                root.querySelectorAll?.('img[data-auth-src]').forEach(img => intersection.unobserve(img));
            };

            new MutationObserver(records => {
                records.forEach(record => {
                    record.addedNodes.forEach(scan);
                    record.removedNodes.forEach(unscan);
                });
            }).observe(document.body, { childList: true, subtree: true });
            scan(document.body);
        }

        function showSeriesEpisodesModal(seriesId, seriesTitle) {
            const modalTitle = document.getElementById('modal-title');
            if (modalTitle) modalTitle.textContent = seriesTitle;
            
            const modalBody = document.getElementById('modal-body');
            const modalFooter = document.getElementById('modal-footer');
            const modal = document.getElementById('modal');
            if (!modalBody || !modalFooter || !modal) return;
            
            modalBody.innerHTML = `
                <div class="loading"><div class="spinner"></div>Loading episodes...</div>
            `;
            modalFooter.innerHTML = `
                <button class="header-btn" onclick="closeModal()">Close</button>
                <button class="header-btn primary" onclick="searchSeriesById('${escapeJsString(seriesId)}')">Open series</button>
            `;
            modal.classList.add('active');
            const loadingMessage = modalBody.firstElementChild;

            (async () => {
                try {
                    const res = await fetch(`/api/v1/series/${encodeURIComponent(seriesId)}/episodes`);
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const episodes = await res.json();
                    // Another dialog may have replaced this one while the episodes were loading.
                    if (!loadingMessage.isConnected) return;
                    modalBody.innerHTML = `
                        <div class="row-list">
                            ${(episodes || []).slice(0, 10).map(ep => `
                                <div class="row-item">
                                    <div class="row-text">
                                        <div class="row-title">Episode ${escapeHtml(ep.episodeNumber || '?')}</div>
                                        <div class="hint">${escapeHtml(ep.title || 'Unknown')}</div>
                                    </div>
                                    <button class="header-btn" onclick="addEpisodeToQueueWithDetails('${escapeJsString(ep.id)}', '${escapeJsString(ep.title || '')}', '${escapeJsString(seriesTitle)}')">${icon('plus')} Add</button>
                                </div>
                            `).join('')}
                        </div>
                    `;
                } catch (e) {
                    if (loadingMessage.isConnected) modalBody.innerHTML = emptyState('error', 'Failed to load episodes');
                }
            })();
        }

        function searchSeriesById(seriesId) {
            // The Add Download page no longer has its own search bar; go straight to the
            // Browse flow, which loads the series' episodes into Add Download.
            closeModal();
            selectBrowseResult(seriesId);
        }

        async function addEpisodeToQueueWithDetails(episodeId, title, seriesTitle) {
            try {
                const res = await sendDownloadRequest({
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({
                        episodeId: episodeId,
                        title: title || 'Unknown',
                        seriesTitle: seriesTitle || 'Unknown'
                    })
                });
                const admission = await readQueueAdmission(res);
                showToast(admission.data?.message || (admission.added ? 'Added to queue' : 'Episode is already in the queue'), admission.added ? 'success' : 'info');
            } catch (e) {
                showToast(e.message || 'Failed to submit download request', 'error');
            }
        }

        // ================== HISTORY ==================
        function renderHistory(container) {
            container.innerHTML = `
                <div class="page-title">History</div>
                <div class="page-subtitle">Download history and tracked series</div>
                <div class="history-toolbar">
                    <div class="history-filter">
                        <div class="search-field" onclick="openHistorySearchPopup()">
                            ${icon('search')}
                            <input type="text" id="history-search-input" placeholder="Filter history..." aria-label="Filter history"
                                   value="${escapeHtmlAttribute(historySearchQuery)}"
                                   oninput="onHistorySearchInput(this.value)"
                                   onfocus="openHistorySearchPopup()"
                                   onkeydown="if(event.key==='Escape'){closeHistorySearchPopup();this.blur();}">
                            ${historySearchQuery && !historySearchPopupOpen ? '<div class="search-active-dot"></div>' : ''}
                        </div>
                        <div class="search-popup" id="history-search-popup" style="display:none;"></div>
                    </div>
                    <button class="header-btn" onclick="refreshHistory()" title="Check Crunchyroll again for the series shown below">
                        ${icon('refresh')} Refresh
                    </button>
                    <button class="header-btn" onclick="addMissingToQueue()" title="Queue every missing episode across all series">
                        ${icon('download')} Add missing
                    </button>
                    <button class="header-btn" onclick="openSonarrMenu(event)" aria-haspopup="true">
                        ${icon('link')} Sonarr
                    </button>
                    <button class="header-btn" onclick="showHistoryMaintenanceMenu(event)" aria-haspopup="true">
                        ${icon('wrench')} Maintain
                    </button>
                    <div class="history-view-options">
                        <button class="header-btn" onclick="toggleSortMenu(event)" aria-haspopup="true">
                            ${icon('sort')} Sort
                        </button>
                        <div class="segmented" role="group" aria-label="History view">
                            ${[['poster', 'grid', 'Posters'], ['table', 'list', 'Table']].map(([mode, iconName, label]) =>
                                `<button data-history-view="${mode}" class="${historyViewMode === mode ? 'active' : ''}" aria-pressed="${historyViewMode === mode}" onclick="setHistoryView('${mode}')">${icon(iconName)} ${label}</button>`).join('')}
                        </div>
                    </div>
                </div>
                <div id="history-status" class="history-status" role="status"></div>
                <div id="history-content">
                    <div class="loading"><div class="spinner"></div>Loading history...</div>
                </div>
            `;
            if (historyLoaded) renderHistoryContent();
            fetchHistoryData();
            // Restart history auto-refresh interval if it was cleared
            if (!historyIntervalId) {
                historyIntervalId = setInterval(() => {
                    if (currentPage === 'history') fetchHistoryData();
                }, HISTORY_POLL_INTERVAL_MS);
            }
        }

        function fetchHistoryData(forceRefresh = false) {
            if (historyRequest && !forceRefresh) return historyRequest;
            const request = historyRequestGate.begin();
            historyRequest = (async () => {
                try {
                    const res = await fetch('/api/v1/history/rich' + (forceRefresh ? '?forceRefresh=true' : ''), { signal: request.signal });
                    if (!res.ok) throw new Error(`HTTP ${res.status}`);
                    const data = await res.json();
                    if (!historyRequestGate.isCurrent(request)) return;
                    const series = sortedHistory(data || []);
                    const changed = !historyLoaded || JSON.stringify(historyData) !== JSON.stringify(series);
                    historyData = series;
                    historyLoaded = true;
                    // Same endpoint feeds the series-detail modal - keep its cache fresh
                    historyRichData = historyData;
                    if (changed) renderHistoryContent();
                    updateHistoryStatus();
                    // Existing history files may contain the first episode screenshot in the series
                    // image slot. Desktop refreshes series metadata and loads poster_tall; detect that
                    // persisted shape once per session and ask the existing refresh endpoint to repair it.
                    maybeRefreshHistoryCoverArt();
                    // Auto-match against Sonarr once per session so matches "rope in" without the
                    // user manually opening the Sonarr menu (no-op if Sonarr disabled or all matched).
                    // Fire-and-forget so history paints immediately.
                    maybeAutoMatchSonarr();
                } catch (e) {
                    if (!historyRequestGate.isCurrent(request) || e.name === 'AbortError') return;
                    if (historyLoaded) {
                        const status = document.getElementById('history-status');
                        if (status) status.textContent = 'History refresh failed. Showing the last loaded history; retrying automatically.';
                        return;
                    }
                    const el = document.getElementById('history-content');
                    if (el) el.innerHTML = loadFailure('Failed to load history', 'fetchHistoryData()');
                } finally {
                    if (historyRequestGate.isCurrent(request)) historyRequest = null;
                }
            })();
            return historyRequest;
        }

        function updateHistoryStatus() {
            const status = document.getElementById('history-status');
            if (!status) return;
            const unavailable = historyData.some(series => series.sonarrStatusUnavailable);
            status.textContent = unavailable
                ? 'Sonarr file status is temporarily unavailable. Its files cannot be counted until the connection recovers.'
                : config?.sonarr?.enabled && config?.history?.countSonarr === false
                    ? 'Progress counts Cruncharr files. Sonarr files are shown separately; enable Count Sonarr in Settings to include them.'
                    : '';
        }

        function sonarrFileCount(series) {
            return (series.seasons || []).reduce((total, season) => total + (season.episodes || []).filter(episode => episode.sonarrHasFile).length, 0);
        }

        function historySonarrSummary(series) {
            if (!series.sonarrSeriesId) return '';
            if (series.sonarrStatusUnavailable) return 'Sonarr status unavailable';
            return `${sonarrFileCount(series)} in Sonarr`;
        }

        // Sonarr files are already part of the progress count unless Count Sonarr is switched off.
        function historyProgressText(series) {
            const separate = config?.history?.countSonarr === false || series.sonarrStatusUnavailable;
            return [`${seriesHaveCount(series)} of ${countLabel(seriesTotalCount(series), 'episode')}`, separate ? historySonarrSummary(series) : '']
                .filter(Boolean).join(' · ');
        }

        function renderHistoryContent() {
            const content = document.getElementById('history-content');
            if (!content) return;
            const filteredData = getFilteredHistoryData();
            
            if (filteredData.length === 0) {
                content.innerHTML = historyData.length === 0
                    ? emptyState('library', 'No history yet', 'Completed downloads will appear here')
                    : emptyState('search', 'No matches found', 'Try a different search term');
                return;
            }

            if (historyViewMode === 'poster') {
                content.innerHTML = '<div class="history-poster-grid">' + filteredData.map(item => {
                    const sonarrFiles = sonarrFileCount(item);
                    return posterCard({
                        title: item.seriesTitle || 'Unknown',
                        imageUrl: item.thumbnailImageUrl,
                        onclick: `showHistorySeriesDetail('${escapeJsString(item.seriesId)}')`,
                        flag: item.hasNewEpisodes ? 'New' : '',
                        library: item.sonarrSeriesId ? sonarrBadge(sonarrFiles ? 'In Sonarr' : 'Tracked in Sonarr', historySonarrSummary(item), sonarrFiles > 0) : '',
                        lines: [historyProgressText(item)],
                        nextAir: item.sonarrNextAirDate
                    });
                }).join('') + '</div>';
            } else {
                content.innerHTML = `
                    <div class="history-table">
                        <table>
                            <thead>
                                <tr>
                                    <th>Series</th>
                                    <th>Status</th>
                                    <th>Sonarr</th>
                                    <th>Progress</th>
                                    <th><span class="visually-hidden">Actions</span></th>
                                </tr>
                            </thead>
                            <tbody>
                                ${filteredData.map(item => {
                                    const id = escapeJsString(item.seriesId);
                                    const action = (handler, iconName, title) =>
                                        `<button class="btn-icon" onclick="event.stopPropagation(); ${handler}('${id}')" title="${title}" aria-label="${title}">${icon(iconName)}</button>`;
                                    return `
                                    <tr class="clickable" onclick="showHistorySeriesDetail('${id}')">
                                        <td data-label="Series">
                                            <div class="table-title">${escapeHtml(item.seriesTitle) || 'Unknown'}${item.hasNewEpisodes ? ' <span class="badge badge-new">New</span>' : ''}</div>
                                            ${item.seriesDescription ? `<div class="table-desc">${escapeHtml(item.seriesDescription)}</div>` : ''}
                                        </td>
                                        <td data-label="Status">${getHistoryStatusBadge(item)}</td>
                                        <td data-label="Sonarr" title="${escapeHtmlAttribute(item.sonarrSlugTitle || '')}">${historySonarrSummary(item) || '<span class="hint">Not matched</span>'}</td>
                                        <td data-label="Progress">${seriesHaveCount(item)} / ${seriesTotalCount(item)}</td>
                                        <td class="table-actions">
                                            ${action('refreshSeries', 'refresh', 'Refresh from Crunchyroll')}
                                            ${action('downloadSeries', 'download', 'Download missing episodes')}
                                            ${item.sonarrSeriesId ? action('matchEpisodesForSeries', 'link', 'Match episodes with Sonarr again') : ''}
                                            ${action('showSeriesSettingsOverride', 'sliders', 'Series settings')}
                                        </td>
                                    </tr>`;
                                }).join('')}
                            </tbody>
                        </table>
                    </div>`;
            }
        }

        function setHistoryView(mode) {
            historyViewMode = mode;
            document.querySelectorAll('[data-history-view]').forEach(button => {
                const active = button.dataset.historyView === mode;
                button.classList.toggle('active', active);
                button.setAttribute('aria-pressed', active);
            });
            renderHistoryContent();
        }

        // ================== ACCOUNT ==================
        function renderAccount(container) {
            container.innerHTML = `
                <div class="page-title">Account</div>
                <div class="page-subtitle">Crunchyroll account details</div>
                <div class="account-container">
                    <div class="account-avatar" id="account-avatar">${icon('user')}</div>
                    <div class="account-name" id="account-name">Not logged in</div>
                    <div class="account-subscription" id="account-subscription">-</div>
                    <div class="button-row">
                        <button class="header-btn primary" id="btn-login" onclick="showLoginModal()">Log in</button>
                        <button class="header-btn" id="btn-logout" onclick="logout()" style="display:none;">Log out</button>
                    </div>
                    <div id="profile-section" class="card account-profiles" style="display:none;">
                        <div class="card-title">Profiles</div>
                        <div id="profile-list" class="row-list"></div>
                    </div>
                </div>
            `;
            fetchAuthStatus();
        }

        async function fetchAuthStatus() {
            try {
                const res = await fetch('/api/v1/auth/status');
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                authStatus = await res.json();
                updateTopbarProfile();
                const nameEl = document.getElementById('account-name');
                const subEl = document.getElementById('account-subscription');
                const avatarEl = document.getElementById('account-avatar');
                const loginBtn = document.getElementById('btn-login');
                const logoutBtn = document.getElementById('btn-logout');
                const profileSection = document.getElementById('profile-section');
                const profileList = document.getElementById('profile-list');

                if (authStatus.isAuthenticated) {
                    if (nameEl) nameEl.textContent = authStatus.username || 'User';
                    if (subEl) { subEl.textContent = authStatus.hasPremium ? 'Premium' : 'Free'; subEl.title = ''; }
                    if (avatarEl) avatarEl.innerHTML = artwork(resolveAvatarUrl(authStatus.avatar), 'user');
                    if (loginBtn) loginBtn.style.display = 'none';
                    if (logoutBtn) logoutBtn.style.display = '';
                    
                    // Render profiles
                    const profiles = authStatus.multiProfile || [];
                    if (profiles.length > 1 && profileSection && profileList) {
                        profileSection.style.display = 'block';
                        profileList.innerHTML = profiles.map(p => `
                            <div class="row-item ${p.isSelected ? 'selected' : ''}">
                                <div class="profile-initial">${p.profileName ? escapeHtml(p.profileName.charAt(0).toUpperCase()) : '?'}</div>
                                <div class="row-text">
                                    <div class="row-title">${escapeHtml(p.profileName) || 'Unknown'}</div>
                                    <div class="hint">${escapeHtml(p.username || '')}</div>
                                </div>
                                ${p.isSelected
                                    ? '<span class="badge badge-downloading">Active</span>'
                                    : `<button class="header-btn" onclick="switchProfile('${escapeJsString(p.profileId || '')}', ${p.isPinProtected ? 'true' : 'false'})" ${(!p.canSwitch || !p.profileId) ? 'disabled' : ''}>${p.isPinProtected ? icon('lock') : ''} Switch</button>`
                                }
                            </div>
                        `).join('');
                    } else if (profileSection) {
                        profileSection.style.display = 'none';
                    }
                } else if (authStatus.sessionError) {
                    // Saved login whose refresh is failing: it is kept and retried, browsing
                    // uses a guest session meanwhile. Logging in again or out both stay available.
                    if (nameEl) nameEl.textContent = (authStatus.username && authStatus.username !== '???') ? authStatus.username : 'Saved login';
                    if (subEl) { subEl.textContent = 'Login not refreshing - retrying'; subEl.title = authStatus.sessionError; }
                    if (avatarEl) avatarEl.innerHTML = icon('user');
                    if (loginBtn) loginBtn.style.display = '';
                    if (logoutBtn) logoutBtn.style.display = '';
                    if (profileSection) profileSection.style.display = 'none';
                } else {
                    if (nameEl) nameEl.textContent = 'Not logged in';
                    if (subEl) { subEl.textContent = 'Anonymous mode'; subEl.title = ''; }
                    if (avatarEl) avatarEl.innerHTML = icon('user');
                    if (loginBtn) loginBtn.style.display = '';
                    if (logoutBtn) logoutBtn.style.display = 'none';
                    if (profileSection) profileSection.style.display = 'none';
                }
            } catch (e) { console.error('Auth status failed:', e); }
        }

        async function switchProfile(profileId, isPinProtected) {
            try {
                let pin = null;
                if (isPinProtected) {
                    pin = prompt('This profile is protected. Enter its PIN:');
                    if (pin === null) return; // user cancelled
                    pin = pin.trim();
                    if (!pin) { showToast('PIN is required for this profile', 'error'); return; }
                }
                showToast('Switching profile...', 'info');
                const res = await fetch('/api/v1/auth/profiles/switch', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(pin ? { profileId, pin } : { profileId })
                });
                const data = await res.json().catch(() => ({}));
                if (res.ok && data.success) {
                    showToast('Profile switched successfully', 'success');
                    fetchAuthStatus();
                } else {
                    showToast(data.detail || data.message || `Failed to switch profile (HTTP ${res.status})`, 'error');
                }
            } catch (e) {
                showToast('Profile switch error: ' + e.message, 'error');
            }
        }

        function showLoginModal() {
            const modalTitle = document.getElementById('modal-title');
            const modalBody = document.getElementById('modal-body');
            const modalFooter = document.getElementById('modal-footer');
            const modalEl = document.getElementById('modal');
            if (modalTitle) modalTitle.textContent = 'Log in to Crunchyroll';
            if (modalBody) modalBody.innerHTML = `
                <div class="form-group">
                    <label class="form-label">Email</label>
                    <input type="email" class="form-input" id="login-email" placeholder="your@email.com" onkeydown="if(event.key==='Enter'){event.preventDefault();doLogin();}">
                </div>
                <div class="form-group">
                    <label class="form-label">Password</label>
                    <div class="input-row">
                        <input type="password" class="form-input" id="login-password" placeholder="Password" onkeydown="if(event.key==='Enter'){event.preventDefault();doLogin();}">
                        <button type="button" class="btn-icon" id="password-toggle" onclick="togglePasswordVisibility()" title="Show password" aria-label="Show password">${icon('eye')}</button>
                    </div>
                </div>
                <div id="login-error" class="text-error" role="alert" style="display:none;"></div>
            `;
            if (modalFooter) modalFooter.innerHTML = `
                <button class="header-btn" onclick="closeModal()">Cancel</button>
                <button class="header-btn primary" id="login-btn" onclick="doLogin()">Log in</button>
            `;
            if (modalEl) modalEl.classList.add('active');
            // Focus email field
            setTimeout(() => document.getElementById('login-email')?.focus(), 100);
        }

        function togglePasswordVisibility() {
            const pwInput = document.getElementById('login-password');
            const toggle = document.getElementById('password-toggle');
            if (!pwInput || !toggle) return;
            const show = pwInput.type === 'password';
            pwInput.type = show ? 'text' : 'password';
            toggle.innerHTML = icon(show ? 'eyeOff' : 'eye');
            toggle.title = show ? 'Hide password' : 'Show password';
            toggle.setAttribute('aria-label', toggle.title);
        }

        function validateEmail(email) {
            return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email);
        }

        async function doLogin() {
            const emailEl = document.getElementById('login-email');
            const passwordEl = document.getElementById('login-password');
            const loginBtn = document.getElementById('login-btn');
            const errorEl = document.getElementById('login-error');
            
            if (!emailEl || !passwordEl) { showToast('Login form not found', 'error'); return; }
            
            const email = emailEl.value.trim();
            const password = passwordEl.value;
            
            // Validation
            if (!email || !password) {
                if (errorEl) { errorEl.textContent = 'Email and password are required'; errorEl.style.display = 'block'; }
                return;
            }
            if (!validateEmail(email)) {
                if (errorEl) { errorEl.textContent = 'Please enter a valid email address'; errorEl.style.display = 'block'; }
                return;
            }
            
            // Loading state
            if (loginBtn) {
                loginBtn.disabled = true;
                loginBtn.textContent = 'Logging in...';
            }
            if (errorEl) errorEl.style.display = 'none';
            
            try {
                const res = await fetch('/api/v1/auth/login', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ email, password })
                });
                const data = await res.json();
                if (res.ok && data.success) {
                    showToast('Logged in successfully', 'success');
                    closeModal();
                    // Fetch auth status and auto-select profile if needed
                    await fetchAuthStatus();
                    await autoSelectProfileIfNeeded();
                } else {
                    const msg = data.message || 'Login failed';
                    if (errorEl) { errorEl.textContent = msg; errorEl.style.display = 'block'; }
                    else showToast(msg, 'error');
                }
            } catch (e) {
                const msg = 'Login error: ' + e.message;
                if (errorEl) { errorEl.textContent = msg; errorEl.style.display = 'block'; }
                else showToast(msg, 'error');
            } finally {
                if (loginBtn) {
                    loginBtn.disabled = false;
                    loginBtn.textContent = 'Log in';
                }
            }
        }

        async function autoSelectProfileIfNeeded() {
            try {
                const res = await fetch('/api/v1/auth/status');
                if (!res.ok) return;
                const status = await res.json();
                
                if (status.isAuthenticated && status.multiProfile && status.multiProfile.length > 1) {
                    // Find the currently selected profile
                    const selectedProfile = status.multiProfile.find(p => p.isSelected);
                    if (selectedProfile && selectedProfile.profileId) {
                        showToast(`Active profile: ${selectedProfile.profileName || selectedProfile.username || 'Default'}`, 'success');
                        return;
                    }
                    // If no profile is selected, auto-select the first available one
                    const firstAvailable = status.multiProfile.find(p => p.canSwitch && p.profileId);
                    if (firstAvailable) {
                        showToast(`Auto-selecting profile: ${firstAvailable.profileName || firstAvailable.username || 'Default'}`, 'info');
                        await switchProfile(firstAvailable.profileId, firstAvailable.isPinProtected);
                    }
                }
            } catch (e) {
                console.warn('Auto profile selection failed:', e);
            }
        }

        async function logout() {
            try {
                const res = await fetch('/api/v1/auth/logout', { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Logged out', 'success');
                fetchAuthStatus();
            } catch (e) { showToast('Logout failed', 'error'); }
        }

        // ================== SETTINGS ==================
        const LANG_OPTIONS = [
            {value:'ja-JP',label:'Japanese'},{value:'en-US',label:'English'},{value:'en-IN',label:'English (India)'},
            {value:'de-DE',label:'German'},
            {value:'es-ES',label:'Spanish (Spain)'},{value:'es-419',label:'Spanish (Latin America)'},
            {value:'fr-FR',label:'French'},{value:'it-IT',label:'Italian'},{value:'pt-BR',label:'Portuguese (Brazil)'},
            {value:'pt-PT',label:'Portuguese (Portugal)'},{value:'ru-RU',label:'Russian'},{value:'hi-IN',label:'Hindi'},
            {value:'ar-SA',label:'Arabic'},{value:'zh-CN',label:'Chinese (Mainland China)'},
            {value:'zh-HK',label:'Chinese (Hong Kong)'},{value:'zh-TW',label:'Chinese (Taiwan)'},{value:'ko-KR',label:'Korean'},
            {value:'pl-PL',label:'Polish'},{value:'tr-TR',label:'Turkish'},{value:'th-TH',label:'Thai'},
            {value:'vi-VN',label:'Vietnamese'},{value:'id-ID',label:'Indonesian'},{value:'ms-MY',label:'Malay'},
            {value:'ca-ES',label:'Catalan'},
            {value:'ta-IN',label:'Tamil'},{value:'te-IN',label:'Telugu'}
        ];

        function languageName(locale) {
            return LANG_OPTIONS.find(option => option.value === locale)?.label || locale;
        }

        // Calendar language codes match Crunchyroll simulcast calendar filter keys
        const CALENDAR_LANG_OPTIONS = [
            {value:'en-us', label:'English (US)'},
            {value:'es', label:'Spanish'},
            {value:'es-es', label:'Spanish (Spain)'},
            {value:'pt-br', label:'Portuguese (Brazil)'},
            {value:'pt-pt', label:'Portuguese (Portugal)'},
            {value:'fr', label:'French'},
            {value:'de', label:'German'},
            {value:'it', label:'Italian'},
            {value:'ru', label:'Russian'},
            {value:'ar', label:'Arabic'},
            {value:'hi', label:'Hindi'}
        ];

        const STREAM_ENDPOINT_OPTIONS = [
            {value:'tv/android_tv',label:'Android TV'},
            {value:'android/phone',label:'Android Phone'},
            {value:'android/tablet',label:'Android Tablet'},
            {value:'tv/samsung',label:'Samsung TV'},
            {value:'tv/vidaa',label:'Vidaa TV'},
            {value:'web/firefox',label:'Firefox'},
            {value:'web/chrome',label:'Chrome'},
            {value:'web/edge',label:'Edge'},
            {value:'web/fallback',label:'Web Fallback'},
            {value:'console/switch',label:'Nintendo Switch'},
            {value:'console/ps4',label:'PlayStation 4'},
            {value:'console/ps5',label:'PlayStation 5'},
            {value:'console/xbox_one',label:'Xbox One'}
        ];

        // Device labels only - auth credentials managed server-side
        const STREAM_DEVICE_LABELS = {
            'tv/android_tv': 'Android TV',
            'android/phone': 'Android Phone',
            'android/tablet': 'Android Tablet',
            'tv/samsung': 'Samsung TV',
            'tv/vidaa': 'Vidaa TV',
            'web/firefox': 'Firefox',
            'web/chrome': 'Chrome',
            'web/edge': 'Edge',
            'web/fallback': 'Web',
            'console/switch': 'Nintendo Switch',
            'console/ps4': 'PlayStation 4',
            'console/ps5': 'PlayStation 5',
            'console/xbox_one': 'Xbox One'
        };

        function updateStreamDefaults(endpointNum){
            const useDefault = document.getElementById('setting-stream-use-default' + (endpointNum===2?'-2':''))?.checked ?? true;
            const fields = document.querySelectorAll('.stream-field-' + endpointNum);
            fields.forEach(f => {
                f.classList.toggle('is-disabled', useDefault);
                const input = f.querySelector('input');
                if (input) input.disabled = useDefault;
            });
            
            if (useDefault){
                const endpoint = document.getElementById('setting-stream-endpoint' + (endpointNum===2?'-2':''))?.value || 'tv/android_tv';
                const label = STREAM_DEVICE_LABELS[endpoint] || endpoint;
                const deviceTypeEl = document.getElementById('setting-stream-device-type' + (endpointNum===2?'-2':''));
                if (deviceTypeEl) deviceTypeEl.value = label;
                const deviceNameEl = document.getElementById('setting-stream-device-name' + (endpointNum===2?'-2':''));
                if (deviceNameEl) deviceNameEl.value = label;
                // Auth/User-Agent cleared - server handles defaults when useDefault=true
                const authEl = document.getElementById('setting-stream-auth' + (endpointNum===2?'-2':''));
                if (authEl) authEl.value = '';
                const uaEl = document.getElementById('setting-stream-ua' + (endpointNum===2?'-2':''));
                if (uaEl) uaEl.value = '';
            }
        }

        function getMultiSelect(id) {
            const el = document.getElementById(id);
            return el ? Array.from(el.selectedOptions).map(o => o.value) : [];
        }
        function listInputRow(placeholder, value = '') {
            return `<div class="list-row"><input type="text" class="form-input list-item" value="${escapeHtmlAttribute(value)}" placeholder="${escapeHtmlAttribute(placeholder)}"><button type="button" class="btn-icon danger" title="Remove" aria-label="Remove" onclick="removeListInputRow(this)">${icon('trash')}</button></div>`;
        }
        function renderListInput(id, items, placeholder) {
            return `<div class="list-input" id="${id}">${(items || []).map(value => listInputRow(placeholder, value || '')).join('')}
                <button type="button" class="header-btn" onclick="this.insertAdjacentHTML('beforebegin', listInputRow('${escapeJsString(placeholder)}'))">${icon('plus')} Add option</button></div>`;
        }
        function removeListInputRow(button) {
            const list = button.closest('.list-input');
            button.closest('.list-row').remove();
            // Removing a row fires no input event, so tell the autosave listener about it.
            list.dispatchEvent(new Event('change', { bubbles: true }));
        }
        function getListInput(id) {
            const el = document.getElementById(id);
            return el ? Array.from(el.querySelectorAll('.list-item')).map(i => i.value).filter(v => v) : [];
        }

        function renderSettings(container) {
            container.innerHTML = `
                <div class="page-title">Settings</div>
                <div class="page-subtitle">Configure Cruncharr</div>
                <div class="settings-tabs">
                    <div class="settings-cat">
                        <span class="settings-cat-label" title="Settings that affect how the app itself runs and integrates">Application</span>
                        <div class="settings-cat-tabs">
                            <button class="settings-tab ${settingsTab === 'general' ? 'active' : ''}" onclick="setSettingsTab('general', event)">General</button>
                            <button class="settings-tab ${settingsTab === 'download' ? 'active' : ''}" onclick="setSettingsTab('download', event)">Download</button>
                            <button class="settings-tab ${settingsTab === 'queue' ? 'active' : ''}" onclick="setSettingsTab('queue', event)">Queue</button>
                            <button class="settings-tab ${settingsTab === 'scheduler' ? 'active' : ''}" onclick="setSettingsTab('scheduler', event)">Scheduler</button>
                            <button class="settings-tab ${settingsTab === 'history' ? 'active' : ''}" onclick="setSettingsTab('history', event)">History</button>
                            <button class="settings-tab ${settingsTab === 'sonarr' ? 'active' : ''}" onclick="setSettingsTab('sonarr', event)">Sonarr</button>
                            <button class="settings-tab ${settingsTab === 'notifications' ? 'active' : ''}" onclick="setSettingsTab('notifications', event)">Notifications</button>
                            <button class="settings-tab ${settingsTab === 'proxy' ? 'active' : ''}" onclick="setSettingsTab('proxy', event)">Proxy</button>
                            <button class="settings-tab ${settingsTab === 'flaresolverr' ? 'active' : ''}" onclick="setSettingsTab('flaresolverr', event)">FlareSolverr</button>
                            <button class="settings-tab ${settingsTab === 'appearance' ? 'active' : ''}" onclick="setSettingsTab('appearance', event)">Appearance</button>
                        </div>
                    </div>
                    <div class="settings-cat">
                        <span class="settings-cat-label" title="Settings that affect what is fetched from Crunchyroll and how the downloaded files are built">Crunchyroll</span>
                        <div class="settings-cat-tabs">
                            <button class="settings-tab ${settingsTab === 'crunchyroll' ? 'active' : ''}" onclick="setSettingsTab('crunchyroll', event)">Account &amp; Languages</button>
                            <button class="settings-tab ${settingsTab === 'filename' ? 'active' : ''}" onclick="setSettingsTab('filename', event)">Filename</button>
                            <button class="settings-tab ${settingsTab === 'muxing' ? 'active' : ''}" onclick="setSettingsTab('muxing', event)">Muxing</button>
                            <button class="settings-tab ${settingsTab === 'calendar' ? 'active' : ''}" onclick="setSettingsTab('calendar', event)">Calendar</button>
                        </div>
                    </div>
                </div>
                <div id="settings-content">
                    <div class="loading"><div class="spinner"></div>Loading settings...</div>
                </div>
                <div class="settings-footer">
                    <span class="hint" id="autosave-hint">Changes are saved automatically</span>
                    <button class="header-btn" onclick="resetCurrentTab()" title="Reset only the settings on this tab to their defaults">Reset tab to default</button>
                    <button class="header-btn danger" onclick="resetAllSettings()" title="Reset every setting to default (keeps you logged in)">Reset all settings</button>
                </div>
            `;
            fetchConfig().then(() => { renderSettingsTab(); attachSettingsAutoSave(); });
        }

        // Auto-save: any change to a control in the settings panel persists the current
        // tab (debounced). Replaces the old explicit "Save Settings" button. The listener
        // lives on the #settings-content container, which survives tab switches.
        function attachSettingsAutoSave() {
            const el = document.getElementById('settings-content');
            if (!el || el._autosaveBound) return;
            el._autosaveBound = true;
            const scheduleSave = () => {
                clearTimeout(window._settingsSaveTimer);
                window._settingsSaveTimer = setTimeout(() => {
                    window._settingsSaveTimer = null;
                    startSettingsSave();
                }, 500);
            };
            el.addEventListener('change', scheduleSave);
            el.addEventListener('input', scheduleSave);
        }

        function startSettingsSave() {
            // Serialize settings writes so a slower, older request can never finish after and
            // overwrite a newer change. saveSettings handles failures and resolves to a boolean.
            const previousSave = window._settingsSavePromise || Promise.resolve(true);
            const pendingSave = previousSave
                .catch(() => false)
                .then(() => saveSettings())
                .catch(() => {
                    showToast('Error saving settings', 'error');
                    return false;
                });
            window._settingsSavePromise = pendingSave;
            pendingSave.finally(() => {
                if (window._settingsSavePromise === pendingSave) window._settingsSavePromise = null;
            });
            return pendingSave;
        }


        async function schedulerRequest(path = 'status', method = 'GET', data) {
            const res = await fetch('/api/v1/scheduler/' + path, {
                method, headers: { 'Content-Type': 'application/json' },
                ...(data === undefined ? {} : { body: JSON.stringify(data) })
            });
            const result = res.status === 204 ? {} : await res.json();
            if (!res.ok) throw new Error(result.message || result.error || 'Scheduler request failed');
            return result;
        }

        async function updateScheduleButtons() {
            try {
                const state = await schedulerRequest();
                document.querySelectorAll('[data-schedule-series]').forEach(button => {
                    const sub = state.subscriptions.find(s => s.seriesId === button.dataset.scheduleSeries);
                    button.textContent = sub?.enabled ? 'Pause schedule' : sub ? 'Resume schedule' : 'Schedule new episodes';
                    button.disabled = false;
                });
            } catch (e) { showToast(e.message, 'error'); }
        }

        async function toggleSeriesSchedule(button) {
            const seriesId = button.dataset.scheduleSeries;
            if (!seriesId) return;
            button.disabled = true;
            try {
                const state = await schedulerRequest();
                const sub = state.subscriptions.find(s => s.seriesId === seriesId);
                button.textContent = 'Saving schedule…';
                const result = await schedulerRequest('subscriptions/' + encodeURIComponent(seriesId), 'PUT', { enabled: !sub?.enabled });
                showToast(sub?.enabled ? 'Schedule paused' : 'New episodes scheduled. Existing episodes stay unchanged.', 'success');
                if (!result.canDownload) showToast('The schedule is saved. Enable Sonarr requests or sign in with Premium.', 'info');
                await updateScheduleButtons();
                if (settingsTab === 'scheduler' && currentPage === 'settings') await renderSchedulerSettings();
            } catch (e) { showToast(e.message, 'error'); await updateScheduleButtons(); }
            finally { button.disabled = false; }
        }

        async function removeSeriesSchedule(seriesId) {
            try {
                await schedulerRequest('subscriptions/' + encodeURIComponent(seriesId), 'DELETE');
                await renderSchedulerSettings();
            } catch (e) { showToast(e.message, 'error'); }
        }

        // One line per show: every episode that was not added is counted under its reason.
        function schedulerShowLine(show) {
            if (show.error) return show.error;
            const parts = [];
            if (show.added) parts.push(`${show.added} added`);
            if (show.alreadyQueued) parts.push(`${show.alreadyQueued} already queued`);
            if (show.haveFile) parts.push(`${show.haveFile} already downloaded`);
            if (show.missingFromBaseline) parts.push(`${show.missingFromBaseline} missing from before you subscribed`);
            if (show.waitingForLanguage) parts.push(`${show.waitingForLanguage} waiting for your languages`);
            if (show.notReleased) parts.push(`${show.notReleased} not released yet`);
            if (show.excluded) parts.push(`${show.excluded} skipped (specials or unmonitored)`);
            return parts.join(' · ') || 'No episodes in History';
        }

        function showSchedulerRunToast(summary) {
            if (typeof showToast !== 'function') return;
            if (!summary) { showToast('Scheduler check finished', 'success'); return; }
            const shows = summary.shows || [];
            const missing = shows.reduce((total, show) => total + (show.missingFromBaseline || 0), 0);
            const noun = count => count === 1 ? 'episode' : 'episodes';
            if (summary.autoAdded?.length) {
                showToast(`New shows added: ${summary.autoAdded.join(', ')}`, 'success');
            }
            if (summary.failed) {
                showToast(`${summary.added} ${noun(summary.added)} added, but ${summary.failed} of ${shows.length} shows could not be checked. See Settings → Scheduler.`, 'error');
            } else if (summary.added) {
                showToast(`${summary.added} ${noun(summary.added)} ${summary.backfill ? 'queued from the back catalog' : 'added'}`, 'success');
            } else if (summary.backfill) {
                showToast('Nothing missing: every released episode is downloaded, queued, or waiting for your languages.', 'info');
            } else {
                showToast('No new episodes.' + (missing ? ` ${missing} older ${noun(missing)} without a file came out before you subscribed. Use Download missing in Settings → Scheduler.` : ''), 'info');
            }
        }

        async function backfillSeriesSchedule(button) {
            const seriesId = button.dataset.backfillSeries;
            if (!seriesId || !confirm(`Queue every released episode of ${button.dataset.title} that has no file yet? New releases are still added automatically.`)) return;
            button.disabled = true;
            button.textContent = 'Checking…';
            try {
                const result = await schedulerRequest('subscriptions/' + encodeURIComponent(seriesId) + '/backfill', 'POST');
                showSchedulerRunToast(result.summary);
                fetchQueueStats();
            } catch (e) { showToast(e.message, 'error'); }
            finally { if (settingsTab === 'scheduler' && currentPage === 'settings') await renderSchedulerSettings(); }
        }

        function schedulerStatusText(state) {
            const status = !state.historyEnabled ? 'History is disabled. Enable it in Settings → History.'
                : !state.enabled ? 'Scheduler paused.' : state.isRunning ? 'Checking releases…'
                : state.nextRun ? 'Next check: ' + new Date(state.nextRun).toLocaleString() + '.' : 'No active subscriptions.';
            return status + (state.canDownload ? (state.destination === 'sonarr' ? ' New episodes will be requested from Sonarr.' : '') : ' Enable Sonarr requests or sign in with Premium.')
                + (state.destination === 'sonarr' ? '' : state.autoDownload ? ' Queued downloads start automatically.'
                    : ' Enable Settings → Queue → Auto Download to start queued episodes automatically.');
        }

        async function renderSchedulerSettings() {
            const content = document.getElementById('settings-content');
            try {
                const state = await schedulerRequest();
                if (!content || settingsTab !== 'scheduler') return;
                content.innerHTML = `<div class="settings-section">
                    <div class="settings-section-header"><span class="settings-section-title">Scheduled New Episodes</span></div>
                    <div class="settings-section-body">
                        <p class="setting-note">Open a series from Browse, Search or History and choose <strong>Schedule new episodes</strong>. Only episodes released after you subscribe are added; use <strong>Download missing</strong> to also queue older episodes that have no file. Series and season language settings apply; existing Sonarr files are skipped.</p>
                        <div class="setting-row"><div><div class="setting-label">Enable Scheduler</div><div class="setting-desc">Pause or resume checks for all subscriptions.</div></div><label class="toggle-switch"><input id="setting-scheduler-enabled" type="checkbox" ${state.enabled ? 'checked' : ''}><span class="toggle-slider"></span></label></div>
                        <div class="setting-row"><div><div class="setting-label">Check Every (minutes)</div><div class="setting-desc">New releases enter the queue at the next check. Default: 15 minutes.</div></div><input class="form-input" id="setting-scheduler-interval" type="number" min="1" max="1440" value="${state.intervalMinutes}"></div>
                        <div class="setting-row"><div><div class="setting-label">Automatically Add New Shows</div><div class="setting-desc">When a new series releases its first episode with one of the audio languages below, schedule it with that audio and send it to Sonarr. Only shows that premiere after you turn this on are added.</div></div><label class="toggle-switch"><input id="setting-scheduler-autoadd" type="checkbox" ${state.autoAddNewSeries ? 'checked' : ''}><span class="toggle-slider"></span></label></div>
                        <div class="setting-row"><div><div class="setting-label">Audio (Dub) for New Shows</div><div class="setting-desc">The spoken language a new show must premiere in, for example English for English dubs or Japanese for the original audio. Hold Ctrl or Cmd to choose more than one.</div></div><select class="form-select" id="setting-scheduler-autoadd-langs" multiple>${LANG_OPTIONS.map(o => `<option value="${escapeHtmlAttribute(o.value)}" ${(state.autoAddLanguages || []).includes(o.value) ? 'selected' : ''}>${escapeHtml(o.label)}</option>`).join('')}</select></div>
                        <div class="setting-row"><div><div class="setting-label">Subtitles for New Shows</div><div class="setting-desc">Subtitles to download with these shows, for example English with Japanese audio. Leave none selected to use the Softsubs Languages setting.</div></div><select class="form-select" id="setting-scheduler-autoadd-subs" multiple>${LANG_OPTIONS.map(o => `<option value="${escapeHtmlAttribute(o.value)}" ${(state.autoAddSubtitles || []).includes(o.value) ? 'selected' : ''}>${escapeHtml(o.label)}</option>`).join('')}</select></div>
                    </div></div>
                    <div class="settings-section">
                    <div class="settings-section-header"><span class="settings-section-title">Release Checks</span></div>
                    <div class="settings-section-body">
                        <div class="setting-row">
                            <div>
                                <div class="setting-label" role="status" id="scheduler-summary">${escapeHtml(schedulerStatusText(state))}</div>
                                ${state.lastRun ? `<div class="setting-desc">Last check: ${escapeHtml(new Date(state.lastRun).toLocaleString())} · ${state.lastQueuedCount} added to queue</div>` : ''}
                            </div>
                            <button class="header-btn" id="btn-scheduler-run" onclick="triggerScheduler()">${icon('zap')} <span>Run now</span></button>
                        </div>
                        ${state.lastRunSummary?.autoAdded?.length ? `<p class="setting-note">New shows added: ${state.lastRunSummary.autoAdded.map(title => escapeHtml(title)).join(', ')}</p>` : ''}
                        ${state.lastRunSummary?.autoAddError ? `<p class="text-error" role="alert">${escapeHtml(state.lastRunSummary.autoAddError)}</p>` : ''}
                        ${state.lastRunSummary?.shows?.length ? `<ul class="scheduler-results">${state.lastRunSummary.shows.map(show => `<li${show.error ? ' class="text-error" role="alert"' : ''}><strong>${escapeHtml(show.title)}</strong>: ${escapeHtml(schedulerShowLine(show))}</li>`).join('')}</ul>` : ''}
                        ${state.lastError ? `<p class="text-error" role="alert">${escapeHtml(state.lastError)}</p>` : ''}
                    </div></div>
                    <div class="settings-section">
                    <div class="settings-section-header"><span class="settings-section-title">Scheduled Shows</span><span class="settings-section-desc">${countLabel(state.subscriptions.length, 'show')}</span></div>
                    <div class="settings-section-body">
                        <div class="row-list">${state.subscriptions.map(sub => `
                            <div class="row-item">
                                <div class="row-text row-title">${escapeHtml(sub.title)}</div>
                                <div class="button-row">
                                    <button class="header-btn" data-schedule-series="${escapeHtmlAttribute(sub.seriesId)}" onclick="toggleSeriesSchedule(this)">${sub.enabled ? 'Pause' : 'Resume'}</button>
                                    <button class="header-btn" data-backfill-series="${escapeHtmlAttribute(sub.seriesId)}" data-title="${escapeHtmlAttribute(sub.title)}" onclick="backfillSeriesSchedule(this)" title="Queue released episodes that have no file yet">Download missing</button>
                                    <button class="header-btn danger" onclick="removeSeriesSchedule('${escapeJsString(sub.seriesId)}')">Remove</button>
                                </div>
                            </div>`).join('') || '<div class="setting-note">No shows scheduled yet.</div>'}</div>
                    </div></div>`;
            } catch (e) { if (settingsTab === 'scheduler') content.textContent = e.message; }
        }

        async function saveSchedulerSettings() {
            const interval = document.getElementById('setting-scheduler-interval');
            if (!interval || !interval.reportValidity()) return false;
            try {
                const selectedValues = id => [...(document.getElementById(id)?.selectedOptions || [])].map(option => option.value);
                const state = await schedulerRequest('settings', 'POST', {
                    enabled: document.getElementById('setting-scheduler-enabled').checked,
                    intervalMinutes: Number(interval.value),
                    autoAddNewSeries: document.getElementById('setting-scheduler-autoadd')?.checked ?? false,
                    autoAddLanguages: selectedValues('setting-scheduler-autoadd-langs'),
                    autoAddSubtitles: selectedValues('setting-scheduler-autoadd-subs')
                });
                const summary = document.getElementById('scheduler-summary');
                if (summary) summary.textContent = schedulerStatusText(state);
                showToast('Scheduler settings saved', 'success');
                return true;
            } catch (e) { showToast(e.message, 'error'); return false; }
        }

        async function loadEncodingPresets() {
            const select = document.getElementById('setting-encode-preset');
            if (!select) return;
            try {
                const res = await fetch('/api/v1/encoding/presets');
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const presets = await res.json();
                const currentValue = select.value;
                if (currentValue && !presets.includes(currentValue)) presets.unshift(currentValue);
                select.innerHTML = '<option value="">None</option>' +
                    (presets || []).map(p => `<option value="${escapeHtmlAttribute(p)}" ${p === currentValue ? 'selected' : ''}>${escapeHtml(p)}</option>`).join('');
            } catch (e) {
                console.error('Failed to load encoding presets:', e);
            }
        }

        // ===== Encoding preset editor (ports upstream "Edit Preset" dialog) =====
        const PRESET_RESOLUTIONS = [
            ['', 'Keep source resolution'],
            ['3840:2160','4K exact (3840:2160)'],['-2:2160','4K keep AR (-2:2160)'],
            ['3440:1440','UWQHD exact (3440:1440)'],['2560:1440','1440p exact (2560:1440)'],
            ['-2:1440','1440p keep AR (-2:1440)'],['2560:1080','UW FHD exact (2560:1080)'],
            ['2160:1080','2:1 exact (2160:1080)'],['1920:1080','1080p exact (1920:1080)'],
            ['-2:1080','1080p keep AR (-2:1080)'],['1920:800','Cinema exact (1920:800)'],
            ['1600:900','900p exact (1600:900)'],['1366:768','768p exact (1366:768)'],
            ['1280:960','SXGA exact (1280:960)'],['1280:720','720p exact (1280:720)'],
            ['-2:720','720p keep AR (-2:720)'],['1024:576','576p exact (1024:576)'],
            ['-2:576','576p keep AR (-2:576)'],['960:540','540p exact (960:540)'],
            ['-2:540','540p keep AR (-2:540)'],['854:480','480p exact (854:480)'],
            ['-2:480','480p keep AR (-2:480)'],['800:600','SVGA exact (800:600)'],
            ['768:432','432p exact (768:432)'],['-2:432','432p keep AR (-2:432)'],
            ['720:480','NTSC exact (720:480)'],['704:576','PAL exact (704:576)'],
            ['640:360','360p exact (640:360)'],['-2:360','360p keep AR (-2:360)'],
            ['426:240','240p exact (426:240)'],['-2:240','240p keep AR (-2:240)'],
        ];

        async function openPresetEditor() {
            const title = document.getElementById('modal-title');
            const body = document.getElementById('modal-body');
            const footer = document.getElementById('modal-footer');
            const modal = document.getElementById('modal');
            if (!title || !body || !footer || !modal) return;
            title.textContent = 'Encoding Presets';
            const resOpts = PRESET_RESOLUTIONS.map(([v, d]) => `<option value="${escapeHtmlAttribute(v)}">${escapeHtml(d)}</option>`).join('');
            body.innerHTML = `
                <div class="preset-editor">
                    <div>
                        <div class="card-title">Presets</div>
                        <div id="preset-list" class="row-list"><div class="hint">Loading…</div></div>
                    </div>
                    <div class="preset-form">
                        <input type="hidden" id="pe-original">
                        <label class="form-label">Preset name</label>
                        <input class="form-input" id="pe-name" placeholder="H.265 1080p" oninput="updatePresetCmd()">
                        <label class="form-label">Codec</label>
                        <input class="form-input" id="pe-codec" placeholder="libx265" oninput="updatePresetCmd()">
                        <div class="setting-desc">Leave empty to provide the encoding options through Additional Parameters only.</div>
                        <label class="form-label">Resolution</label>
                        <select class="form-select" id="pe-res" onchange="updatePresetCmd()">${resOpts}</select>
                        <label class="form-label">Frame rate</label>
                        <input class="form-input" id="pe-fps" placeholder="24000/1001" oninput="updatePresetCmd()">
                        <label class="form-label">Quality (CRF / CQ / QP; -1 = encoder default)</label>
                        <input class="form-input" id="pe-crf" type="number" min="-1" max="63" value="28" oninput="updatePresetCmd()">
                        <label class="form-label">Additional parameters</label>
                        <textarea class="form-input" id="pe-params" rows="3" placeholder="-map 0" oninput="updatePresetCmd()">-map 0</textarea>
                        <div class="setting-desc">One parameter (or flag + value) per line.</div>
                        <label class="form-label">Generated FFmpeg command</label>
                        <div id="pe-cmd" class="code-block"></div>
                    </div>
                </div>`;
            footer.innerHTML = `
                <button class="header-btn" type="button" onclick="closeModal()">Close</button>
                <button class="header-btn" type="button" onclick="presetEditorReset()">New preset</button>
                <button class="header-btn primary" type="button" onclick="savePresetEditor()">Save preset</button>`;
            modal.classList.add('active');
            document.getElementById('pe-res').value = '';
            updatePresetCmd();
            await refreshPresetList();
        }

        function presetEditorReset() {
            ['pe-original','pe-name','pe-codec','pe-fps'].forEach(id => { const el = document.getElementById(id); if (el) el.value = ''; });
            const crf = document.getElementById('pe-crf'); if (crf) crf.value = '28';
            const params = document.getElementById('pe-params'); if (params) params.value = '-map 0';
            const res = document.getElementById('pe-res'); if (res) res.value = '';
            updatePresetCmd();
        }

        let presetPreviewGeneration = 0;
        let presetPreviewTimer;
        function updatePresetCmd() {
            const generation = ++presetPreviewGeneration;
            clearTimeout(presetPreviewTimer);
            presetPreviewTimer = setTimeout(async () => {
                const element = document.getElementById('pe-cmd');
                if (!element) return;
                const preset = {
                    presetName: document.getElementById('pe-name')?.value.trim() || 'Preview',
                    codec: document.getElementById('pe-codec')?.value.trim() || '',
                    resolution: document.getElementById('pe-res')?.value || '',
                    frameRate: document.getElementById('pe-fps')?.value.trim() || '',
                    crf: Number(document.getElementById('pe-crf')?.value),
                    additionalParameters: (document.getElementById('pe-params')?.value || '').split('\n').map(s => s.trim()).filter(Boolean)
                };
                try {
                    const res = await fetch('/api/v1/encoding/preview', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(preset) });
                    const data = await res.json();
                    if (generation !== presetPreviewGeneration) return;
                    element.textContent = res.ok ? 'ffmpeg ' + data.arguments.map(a => /\s/.test(a) ? JSON.stringify(a) : a).join(' ') : data.error;
                } catch (e) { if (generation === presetPreviewGeneration) element.textContent = 'Command preview unavailable.'; }
            }, 150);
        }

        async function refreshPresetList() {
            const list = document.getElementById('preset-list');
            if (!list) return;
            try {
                const res = await fetch('/api/v1/encoding/presets/all');
                const all = await res.json();
                if (!res.ok) throw new Error('Failed to load presets');
                const custom = all || [];
                if (custom.length === 0) { list.innerHTML = '<div class="hint">No custom presets yet.</div>'; return; }
                // Reference presets by index instead of serializing the object into the
                // onclick attribute: a preset name containing a quote or angle bracket
                // would otherwise break out of the attribute (broken handler / HTML injection).
                window._customPresets = custom;
                list.innerHTML = custom.map((p, i) => `
                    <div class="row-item">
                        <button type="button" class="row-text row-link" onclick="loadPresetIntoForm(window._customPresets[${i}])">${escapeHtml(p.presetName)}${p.builtIn ? ' (built-in)' : ''}</button>
                        ${p.builtIn ? '' : `<button class="btn-icon danger" title="Delete preset" aria-label="Delete preset" onclick="deletePresetEditor('${escapeJsString(p.presetName)}')">${icon('trash')}</button>`}
                    </div>`).join('');
            } catch (e) { list.innerHTML = '<div class="text-error">Failed to load presets</div>'; }
        }

        function loadPresetIntoForm(p) {
            document.getElementById('pe-original').value = p.presetName || '';
            document.getElementById('pe-name').value = p.builtIn ? p.presetName + ' (custom)' : p.presetName || '';
            document.getElementById('pe-codec').value = p.codec || '';
            document.getElementById('pe-fps').value = p.frameRate || '';
            document.getElementById('pe-crf').value = (p.crf ?? 28);
            document.getElementById('pe-params').value = (p.additionalParameters || []).join('\n');
            const res = document.getElementById('pe-res');
            if (res) {
                const value = p.resolution || '';
                if (!Array.from(res.options).some(o => o.value === value)) res.add(new Option(value, value));
                res.value = value;
            }
            updatePresetCmd();
        }

        async function savePresetEditor() {
            const name = document.getElementById('pe-name')?.value.trim();
            if (!name) { showToast('Preset name required', 'error'); return; }
            const crf = parseInt(document.getElementById('pe-crf')?.value, 10);
            if (isNaN(crf)) { showToast('Quality must be a number', 'error'); return; }
            const preset = {
                presetName: name,
                codec: document.getElementById('pe-codec')?.value.trim() || '',
                resolution: document.getElementById('pe-res')?.value || '',
                frameRate: document.getElementById('pe-fps')?.value.trim() || '',
                crf: crf,
                additionalParameters: (document.getElementById('pe-params')?.value || '').split('\n').map(s => s.trim()).filter(Boolean)
            };
            try {
                const res = await fetch('/api/v1/encoding/presets', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(preset) });
                if (!res.ok) { const e = await res.json().catch(() => ({})); throw new Error(e.error || `HTTP ${res.status}`); }
                showToast('Preset saved', 'success');
                document.getElementById('pe-original').value = name;
                await refreshPresetList();
                await loadEncodingPresets();
            } catch (e) { showToast('Save failed: ' + e.message, 'error'); }
        }

        async function deletePresetEditor(name) {
            try {
                const res = await fetch('/api/v1/encoding/presets/' + encodeURIComponent(name), { method: 'DELETE' });
                if (!res.ok && res.status !== 204) { const e = await res.json().catch(() => ({})); throw new Error(e.error || `HTTP ${res.status}`); }
                showToast('Preset deleted', 'success');
                if (document.getElementById('pe-original')?.value === name) presetEditorReset();
                await refreshPresetList();
                await loadEncodingPresets();
            } catch (e) { showToast('Delete failed: ' + e.message, 'error'); }
        }

        async function setSettingsTab(tab, evt) {
            const switchId = (window._settingsTabSwitchId || 0) + 1;
            window._settingsTabSwitchId = switchId;
            // Persist the current tab before replacing its DOM. Otherwise the debounced save
            // reads the next tab's controls and silently loses the user's last change.
            if (window._settingsSaveTimer) {
                clearTimeout(window._settingsSaveTimer);
                window._settingsSaveTimer = null;
                if (!await startSettingsSave()) return;
            } else if (window._settingsSavePromise) {
                if (!await window._settingsSavePromise) return;
            }
            if (window._settingsTabSwitchId !== switchId) return;
            settingsTab = tab;
            document.querySelectorAll('.settings-tab').forEach(t => t.classList.remove('active'));
            if (evt && evt.target) evt.target.classList.add('active');
            renderSettingsTab();
            if (evt?.target && window.matchMedia('(max-width: 768px)').matches) {
                requestAnimationFrame(() => evt.target.scrollIntoView({ behavior: 'smooth', block: 'nearest', inline: 'center' }));
            }
            populateHwAccels();
        }

        // Populate the Sync HW Accel dropdown with the accelerators ffmpeg supports and
        // the GPU devices actually passed into the container. No-op unless the select is
        // on the current tab.
        async function populateHwAccels() {
            const sel = document.getElementById('setting-sync-hwaccel');
            if (!sel) return;
            const saved = sel.dataset.saved || sel.value || 'none';
            try {
                const res = await fetch('/api/v1/hardware/accelerators');
                if (!res.ok) return;
                const opts = await res.json();
                if (!Array.isArray(opts) || opts.length === 0) return;
                // Keep the saved value selectable even if that GPU is no longer present
                if (saved && saved !== 'none' && !opts.some(o => o.value === saved)) {
                    opts.push({ value: saved, label: saved + ' (saved — not currently available)' });
                }
                sel.innerHTML = opts.map(o =>
                    `<option value="${escapeHtmlAttribute(o.value)}" ${o.value === saved ? 'selected' : ''}>${escapeHtml(o.label)}</option>`
                ).join('');
            } catch (e) { /* keep the single saved option on failure */ }
        }

        // Helper: read stream endpoint property (backend may return PascalCase or camelCase)
        function getStreamProp(endpoint, key, fallback) {
            if (!endpoint) return fallback;
            // Check camelCase first, then PascalCase
            const val = endpoint[key] !== undefined ? endpoint[key] : endpoint[key.charAt(0).toUpperCase() + key.slice(1)];
            return val !== undefined ? val : fallback;
        }

        function renderSettingsTab() {
            if (settingsTab === 'scheduler') { renderSchedulerSettings(); return; }
            const content = document.getElementById('settings-content');
            if (!content) return;
            const dl = config?.download || {};
            const cr = config?.crunchyroll || {};
            const q = config?.queue || {};
            const h = config?.history || {};
            const s = config?.sonarr || {};
            const n = config?.notifications || {};
            const p = config?.proxy || {};
            const f = config?.flareSolverr || {};
            const a = config?.appearance || {};
            const cal = config?.calendar || {};
            const ad = config?.addDownload || {};
            const g = config?.general || {};
            
            switch(settingsTab) {
                case 'general':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">General</span><span class="settings-section-desc">General application settings</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Log Mode</div><div class="setting-desc">Enable verbose logging</div></div><label class="toggle-switch"><input type="checkbox" id="setting-log-mode" ${g.logMode?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Remove Finished Downloads</div><div class="setting-desc">Auto-remove completed items from queue</div></div><label class="toggle-switch"><input type="checkbox" id="setting-remove-finished" ${g.removeFinishedDownload?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Token File Path</div></div><input type="text" class="form-input" id="setting-token-path" value="${escapeHtmlAttribute(g.tokenFilePath||'')}"></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'crunchyroll':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Crunchyroll Settings</span><span class="settings-section-desc">Crunchyroll-specific options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Mark as Watched</div><div class="setting-desc">Mark downloaded episodes as watched on Crunchyroll</div></div><label class="toggle-switch"><input type="checkbox" id="setting-mark-watched" ${cr.markAsWatched?'checked':''}><span class="toggle-slider"></span></label></div>

                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Dub Languages</span><span class="settings-section-desc">Select languages to download</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Dub Languages</div><div class="setting-desc">Hold Ctrl or Cmd to choose more than one</div></div><select class="form-select" id="setting-dub-langs" multiple>${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${(dl.dubLanguages||['ja-JP']).includes(o.value)?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Download Audio Description (AD)</div><div class="setting-desc">Download audio-description tracks for the selected dubs, if available</div></div><label class="toggle-switch"><input type="checkbox" id="setting-dl-ad" ${dl.downloadDescriptionAudio?'checked':''}><span class="toggle-slider"></span></label></div>

                                <div class="setting-row"><div><div class="setting-label">Download Multiple Dubs</div><div class="setting-desc">Download all selected dubs per episode</div></div><label class="toggle-switch"><input type="checkbox" id="setting-download-multi-dub" ${dl.downloadMultipleDubs?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Download First Available Dub</div><div class="setting-desc">Only download the first available dub by priority instead of all selected</div></div><label class="toggle-switch"><input type="checkbox" id="setting-first-dub" ${dl.downloadFirstAvailableDub?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Hardsubs</span><span class="settings-section-desc">Hardsub language settings</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Hardsubs Language</div></div><select class="form-select" id="setting-hard-sub"><option value="none" ${dl.hardSubLang==='none'?'selected':''}>None</option>${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${dl.hardSubLang===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">No-Hardsubs Fallback</div><div class="setting-desc">If no hardsubs exist for the chosen language, download the raw (no-hardsub) video instead</div></div><label class="toggle-switch"><input type="checkbox" id="setting-hard-fallback" ${dl.hardSubRawFallback?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Softsubs</span><span class="settings-section-desc">Subtitle download options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Softsubs Languages</div><div class="setting-desc">Hold Ctrl or Cmd to choose more than one</div></div><select class="form-select" id="setting-soft-subs" multiple>${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${(dl.softSubs||['en-US']).includes(o.value)?'selected':''}>${o.label}</option>`).join('')}</select></div>

                                <div class="setting-row"><div><div class="setting-label">Add ScaledBorderAndShadow</div></div><select class="form-select" id="setting-scaled-border"><option value="DontAdd" ${dl.subsAddScaledBorder==='DontAdd'?'selected':''}>Don't Add</option><option value="ScaledBorderAndShadowYes" ${dl.subsAddScaledBorder==='ScaledBorderAndShadowYes'?'selected':''}>Yes</option><option value="ScaledBorderAndShadowNo" ${dl.subsAddScaledBorder==='ScaledBorderAndShadowNo'?'selected':''}>No</option></select></div>

                                <div class="setting-row"><div><div class="setting-label">Signs as Forced in MKV</div><div class="setting-desc">Flag Signs subtitles as "forced" in the MKV</div></div><label class="toggle-switch"><input type="checkbox" id="setting-signs-forced" ${dl.signsSubsAsForced?'checked':''}><span class="toggle-slider"></span></label></div>

                                <div class="setting-row"><div><div class="setting-label">CC as Hearing Impaired in MKV</div><div class="setting-desc">Flag CC subtitles as hearing-impaired (SDH) in the MKV</div></div><label class="toggle-switch"><input type="checkbox" id="setting-cc-hi" ${dl.ccSubsMuxingFlag?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Convert CC VTT to ASS</div><div class="setting-desc">Convert closed-caption WEBVTT subtitles into ASS format</div></div><label class="toggle-switch"><input type="checkbox" id="setting-cc-convert" ${dl.convertVttToAss?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">CC Font</div><div class="setting-desc">Font applied when CC subtitles are converted to ASS</div></div><input type="text" class="form-input" id="setting-cc-font" value="${escapeHtmlAttribute(dl.ccSubsFont||'Trebuchet MS')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Include Signs Subtitles</div><div class="setting-desc">Download signs/forced-only subtitle tracks</div></div><label class="toggle-switch"><input type="checkbox" id="setting-include-signs" ${dl.includeSignsSubs?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Include CC Subtitles</div><div class="setting-desc">Download Closed Caption tracks</div></div><label class="toggle-switch"><input type="checkbox" id="setting-include-cc" ${dl.includeCcSubs?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Download Duplicate Subs</div><div class="setting-desc">Allow the same subtitle to be downloaded per dub</div></div><label class="toggle-switch"><input type="checkbox" id="setting-subs-dup" ${dl.subsDownloadDuplicate?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Fix CCC Subtitles</div><div class="setting-desc">Clean up Closed Caption Converter output</div></div><label class="toggle-switch"><input type="checkbox" id="setting-fix-ccc" ${dl.fixCccSubtitles?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Skip Subtitles</div><div class="setting-desc">Do not download any subtitles</div></div><label class="toggle-switch"><input type="checkbox" id="setting-skip-subs" ${dl.skipSubs?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">CC Tag</div></div><input type="text" class="form-input" id="setting-cc-tag" value="${escapeHtmlAttribute(dl.ccTag||'CC')}"></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'download':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Download Settings</span><span class="settings-section-desc">Adjust download behavior</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Output Directory</div><div class="setting-desc">Where downloads are saved</div></div><input type="text" class="form-input" id="setting-output-dir" value="${escapeHtmlAttribute(dl.outputDirectory||'/downloads')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Organize Into Folders</div><div class="setting-desc">Save as &lt;output&gt;/Series Title/Season NN/file (Sonarr/Plex layout) instead of all in the root</div></div><label class="toggle-switch"><input type="checkbox" id="setting-organize-folders" ${dl.organizeIntoFolders!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Temp Directory</div><div class="setting-desc">Working dir for downloads + muxing/transcoding when "Use Temp Folder" is on. Point at a RAM disk (tmpfs) to keep that I/O off your SSD.</div></div><input type="text" class="form-input" id="setting-temp-dir" value="${escapeHtmlAttribute(dl.tempDirectory||'/tmp/cruncharr')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Use Temp Folder</div><div class="setting-desc">Download, mux and encode in the Temp Directory, then move the finished file to the output folder. Off = work directly in the output folder.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-use-temp" ${dl.useTempFolder?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">RAM Limit (GB)</div><div class="setting-desc">Only when the Temp Directory is a RAM disk (tmpfs): new downloads wait until Cruncharr's memory, including the encoder and temp files, fits under this limit. 0 = automatic (a quarter of available memory).</div></div><input type="number" class="form-input" id="setting-temp-memory-limit" min="0" max="1024" step="0.5" value="${Number(dl.tempMemoryLimitGb || 0)}"></div>
                                <div class="setting-row"><div><div class="setting-label">Part Size</div><div class="setting-desc">Download chunk size in MB (larger = fewer requests, more memory)</div></div><input type="number" class="form-input" id="setting-part-size" value="${escapeHtmlAttribute(dl.partSize ?? 10)}" min="1"></div>
                                <div class="setting-row"><div><div class="setting-label">Download Delay (seconds)</div><div class="setting-desc">Delay before each download</div></div><input type="number" class="form-input" id="setting-download-delay" value="${escapeHtmlAttribute(dl.downloadDelaySeconds||0)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Delay Between Dubs</div><div class="setting-desc">Apply the delay per dub instead of per episode</div></div><label class="toggle-switch"><input type="checkbox" id="setting-download-delay-dub-based" ${dl.downloadDelayUseDubBased?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Cooldown Between Downloads (seconds)</div><div class="setting-desc">Delay before starting next download</div></div><input type="number" class="form-input" id="setting-cooldown" value="${escapeHtmlAttribute(dl.cooldownDelaySeconds||0)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Simultaneous Downloads</div></div><input type="number" class="form-input" id="setting-concurrent" value="${escapeHtmlAttribute(dl.simultaneousDownloads||2)}" min="1" max="10"></div>
                                <div class="setting-row"><div><div class="setting-label">Simultaneous Processing Jobs</div></div><input type="number" class="form-input" id="setting-proc-jobs" value="${escapeHtmlAttribute(q.simultaneousProcessingJobs ?? 2)}" min="1"></div>
                                <div class="setting-row"><div><div class="setting-label">Download Speed Limit (KB/s)</div><div class="setting-desc">0 = unlimited</div></div><input type="number" class="form-input" id="setting-speed-limit" value="${escapeHtmlAttribute(dl.downloadSpeedLimit||0)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Show Speed in Bits (Mbps)</div><div class="setting-desc">Display transfer speeds as Mbps instead of MB/s</div></div><label class="toggle-switch"><input type="checkbox" id="setting-speed-bits" ${dl.downloadSpeedInBits?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Retry Attempts</div></div><input type="number" class="form-input" id="setting-retry" value="${escapeHtmlAttribute(dl.retryAttempts||5)}" min="1"></div>
                                <div class="setting-row"><div><div class="setting-label">Retry Delay (seconds)</div></div><input type="number" class="form-input" id="setting-retry-delay" value="${escapeHtmlAttribute(dl.retryDelay||5)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Playback Rate Limit Retry Delay (seconds)</div></div><input type="number" class="form-input" id="setting-rate-limit-delay" value="${escapeHtmlAttribute(dl.playbackRateLimitRetryDelaySeconds||30)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Retry Max Delay (seconds)</div></div><input type="number" class="form-input" id="setting-retry-max-delay" value="${escapeHtmlAttribute(dl.retryMaxDelaySeconds ?? 300)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Use New Download Method</div><div class="setting-desc">Updated download handling; may improve performance and stability</div></div><label class="toggle-switch"><input type="checkbox" id="setting-new-method" ${dl.downloadMethodeNew?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Replace Existing Files</div><div class="setting-desc">Overwrite an existing output file instead of creating a numbered copy</div></div><label class="toggle-switch"><input type="checkbox" id="setting-replace-existing" ${dl.replaceExistingFiles?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Stream Endpoints</span><span class="settings-section-desc">Stream endpoint configuration</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Primary Endpoint</div></div><select class="form-select" id="setting-stream-endpoint" onchange="updateStreamDefaults(1)">${STREAM_ENDPOINT_OPTIONS.map(o=>`<option value="${o.value}" ${(getStreamProp(cr.streamEndpoint,'endpoint','tv/android_tv'))===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Primary Use Default</div></div><label class="toggle-switch"><input type="checkbox" id="setting-stream-use-default" ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'checked':''} onchange="updateStreamDefaults(1)"><span class="toggle-slider"></span></label></div>
                                <div class="setting-row stream-field-1 ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Primary Auth</div></div><input type="text" class="form-input" id="setting-stream-auth" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpoint,'authorization','')):(getStreamProp(cr.streamEndpoint,'authorization','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpoint,'authorization','Authorization'))}" ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row stream-field-1 ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Primary User-Agent</div></div><input type="text" class="form-input" id="setting-stream-ua" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpoint,'userAgent','')):(getStreamProp(cr.streamEndpoint,'userAgent','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpoint,'userAgent','User-Agent'))}" ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row stream-field-1 ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Primary Device Type</div></div><input type="text" class="form-input" id="setting-stream-device-type" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpoint,'deviceType','')):(getStreamProp(cr.streamEndpoint,'deviceType','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpoint,'deviceType','Device Type'))}" ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row stream-field-1 ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Primary Device Name</div></div><input type="text" class="form-input" id="setting-stream-device-name" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpoint,'deviceName','')):(getStreamProp(cr.streamEndpoint,'deviceName','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpoint,'deviceName','Device Name'))}" ${getStreamProp(cr.streamEndpoint,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row"><div><div class="setting-label">Primary Video</div></div><label class="toggle-switch"><input type="checkbox" id="setting-stream-video" ${getStreamProp(cr.streamEndpoint,'video',true)!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Primary Audio</div></div><label class="toggle-switch"><input type="checkbox" id="setting-stream-audio" ${getStreamProp(cr.streamEndpoint,'audio',true)!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Secondary Endpoint</div></div><select class="form-select" id="setting-stream-endpoint-2" onchange="updateStreamDefaults(2)"><option value="" ${!getStreamProp(cr.streamEndpointSecondary,'endpoint','')?'selected':''}>None</option>${STREAM_ENDPOINT_OPTIONS.map(o=>`<option value="${o.value}" ${(getStreamProp(cr.streamEndpointSecondary,'endpoint',''))===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Secondary Use Default</div></div><label class="toggle-switch"><input type="checkbox" id="setting-stream-use-default-2" ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'checked':''} onchange="updateStreamDefaults(2)"><span class="toggle-slider"></span></label></div>
                                <div class="setting-row stream-field-2 ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Secondary Auth</div></div><input type="text" class="form-input" id="setting-stream-auth-2" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpointSecondary,'authorization','')):(getStreamProp(cr.streamEndpointSecondary,'authorization','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpointSecondary,'authorization','Authorization'))}" ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row stream-field-2 ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Secondary User-Agent</div></div><input type="text" class="form-input" id="setting-stream-ua-2" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpointSecondary,'userAgent','')):(getStreamProp(cr.streamEndpointSecondary,'userAgent','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpointSecondary,'userAgent','User-Agent'))}" ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row stream-field-2 ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Secondary Device Type</div></div><input type="text" class="form-input" id="setting-stream-device-type-2" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpointSecondary,'deviceType','')):(getStreamProp(cr.streamEndpointSecondary,'deviceType','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpointSecondary,'deviceType','Device Type'))}" ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row stream-field-2 ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'is-disabled':''}"><div><div class="setting-label">Secondary Device Name</div></div><input type="text" class="form-input" id="setting-stream-device-name-2" value="${escapeHtmlAttribute(getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?(getStreamProp(cr.defaultStreamEndpointSecondary,'deviceName','')):(getStreamProp(cr.streamEndpointSecondary,'deviceName','')))}" placeholder="${escapeHtmlAttribute(getStreamProp(cr.defaultStreamEndpointSecondary,'deviceName','Device Name'))}" ${getStreamProp(cr.streamEndpointSecondary,'useDefault',true)!==false?'disabled':''}></div>
                                <div class="setting-row"><div><div class="setting-label">Secondary Video</div></div><label class="toggle-switch"><input type="checkbox" id="setting-stream-video-2" ${getStreamProp(cr.streamEndpointSecondary,'video',true)!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Secondary Audio</div></div><label class="toggle-switch"><input type="checkbox" id="setting-stream-audio-2" ${getStreamProp(cr.streamEndpointSecondary,'audio',true)!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Video / Audio</span><span class="settings-section-desc">Media download options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Download Video</div></div><label class="toggle-switch"><input type="checkbox" id="setting-dl-video" ${!dl.noVideo?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Download Video for Every Dub</div><div class="setting-desc">Re-download the video for each dub instead of reusing one video file</div></div><label class="toggle-switch"><input type="checkbox" id="setting-dl-video-every" ${!dl.dlVideoOnce?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Keep Files Separate</div><div class="setting-desc">Create a separate output file per dub language instead of one multi-audio file</div></div><label class="toggle-switch"><input type="checkbox" id="setting-keep-separate" ${dl.keepDubsSeparate?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Keep Audio Descriptions Separate</div><div class="setting-desc">When separate dub files are enabled, put audio-description tracks in their own .AD files</div></div><label class="toggle-switch"><input type="checkbox" id="setting-keep-ad-separate" ${dl.keepAudioDescriptionsSeparate?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Video Quality</div></div><select class="form-select" id="setting-quality-video"><option value="best" ${dl.qualityVideo==='best'?'selected':''}>Best Available</option><option value="1080" ${dl.qualityVideo==='1080'?'selected':''}>1080</option><option value="720" ${dl.qualityVideo==='720'?'selected':''}>720</option><option value="480" ${dl.qualityVideo==='480'?'selected':''}>480</option><option value="360" ${dl.qualityVideo==='360'?'selected':''}>360</option><option value="240" ${dl.qualityVideo==='240'?'selected':''}>240</option><option value="worst" ${dl.qualityVideo==='worst'?'selected':''}>Worst</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Download Audio</div></div><label class="toggle-switch"><input type="checkbox" id="setting-dl-audio" ${!dl.noAudio?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Audio Quality</div></div><select class="form-select" id="setting-quality-audio"><option value="best" ${dl.qualityAudio==='best'?'selected':''}>Best Available</option><option value="192kB/s" ${dl.qualityAudio==='192kB/s'?'selected':''}>192kB/s</option><option value="128kB/s" ${dl.qualityAudio==='128kB/s'?'selected':''}>128kB/s</option><option value="96kB/s" ${dl.qualityAudio==='96kB/s'?'selected':''}>96kB/s</option><option value="64kB/s" ${dl.qualityAudio==='64kB/s'?'selected':''}>64kB/s</option><option value="worst" ${dl.qualityAudio==='worst'?'selected':''}>Worst</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Chapters</div><div class="setting-desc">Include chapter markers (intro/outro) in the file</div></div><label class="toggle-switch"><input type="checkbox" id="setting-chapters" ${dl.includeChapters?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'filename':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Filename Settings</span><span class="settings-section-desc">Configure output filenames</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Leading Zeros for Seasons/Episodes</div><div class="setting-desc">Pad season/episode numbers to this many digits (2 → E01)</div></div><input type="number" class="form-input" id="setting-leading-zeros" value="${escapeHtmlAttribute(dl.leadingNumbers ?? 2)}" min="1"></div>
                                <div class="setting-row"><div><div class="setting-label">Filename Whitespace Substitute</div><div class="setting-desc">Replace spaces in filenames with this character (blank = keep spaces)</div></div><input type="text" class="form-input" id="setting-whitespace-sub" value="${escapeHtmlAttribute(dl.filenameWhitespaceSubstitute||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Filename Template (\${var} syntax)</div><div class="setting-desc">Variables: \${seriesTitle}, \${episodeTitle}, \${season}, \${episode}, \${seasonTitle}, \${height}, \${width}, \${quality}, \${dubs}, \${audioLang}, \${seriesId}, \${seasonId}, \${episodeId}</div></div><input type="text" class="form-input" id="setting-filename" value="${escapeHtmlAttribute(dl.filename||'\\${seriesTitle} - S\\${season}E\\${episode} [\\${height}p]')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Filename Template ({var:00} syntax)</div><div class="setting-desc">Advanced: {seriesTitle}, {season:00}, {episode:00}, {height}, {width}, {episodeTitle}, {seasonTitle}, {Quality Full} (WEBDL-1080p), {crSeriesTitle}/{crEpisodeTitle} (always Crunchyroll), {sonarrSeriesTitle}/{sonarrEpisodeTitle}. With Sonarr naming on + matched, series/episode titles, season/episode numbers, illegal-character replacements, and season folders follow Sonarr.</div></div><input type="text" class="form-input" id="setting-filename-template" value="${escapeHtmlAttribute(dl.filenameTemplate||'')}" placeholder="Leave empty to use default above"></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'muxing':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Muxing Settings</span><span class="settings-section-desc">Output and muxing options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Skip Muxing</div></div><label class="toggle-switch"><input type="checkbox" id="setting-skip-mux" ${dl.skipMuxing?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">MP4 Output</div><div class="setting-desc">Output MP4 instead of MKV — not recommended (no soft subs/fonts)</div></div><label class="toggle-switch"><input type="checkbox" id="setting-mux-mp4" ${dl.muxMp4?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">MP3 Output</div><div class="setting-desc">Output MP3 instead of MKV/MP4 when only audio was downloaded</div></div><label class="toggle-switch"><input type="checkbox" id="setting-mux-mp3" ${dl.muxAudioOnlyToMp3?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Keep Subtitles Separate</div><div class="setting-desc">Save subtitles as external files instead of muxing them into the video</div></div><label class="toggle-switch"><input type="checkbox" id="setting-skip-sub-mux" ${dl.skipSubMux?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Default Video</div><div class="setting-desc">Language flagged as the default video track in the muxed file</div></div><select class="form-select" id="setting-default-video"><option value="none" ${(dl.defaultVideo==='none'||!dl.defaultVideo)?'selected':''}>None</option>${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${dl.defaultVideo===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Default Audio</div><div class="setting-desc">Language flagged as the default audio track in the muxed file</div></div><select class="form-select" id="setting-default-audio">${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${(dl.defaultAudio||dl.muxDefaultDub)===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Default Subtitle</div><div class="setting-desc">Language flagged as the default subtitle track in the muxed file</div></div><select class="form-select" id="setting-default-sub">${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${(dl.defaultSub||dl.muxDefaultSub)===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Set Defaults From Crunchyroll Profile</div><div class="setting-desc">When you log in or switch Crunchyroll profiles, set Default Audio/Subtitle to that profile's preferred languages. A manual change here sticks while you stay on the same profile; switching profiles re-syncs.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sync-defaults-profile" ${dl.syncDefaultsFromProfile!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Adaptive Default Language</div><div class="setting-desc">Learn from the audio/subtitle languages you keep picking and offer to make them your default. Opt-in — you confirm each change, and "don't ask again" is remembered.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-adaptive-lang" ${languagePrefsEnabled?'checked':''} onchange="toggleAdaptiveLang(this.checked)"><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Reset Learned Languages</div><div class="setting-desc">Clear the recorded language history behind adaptive defaults</div></div><button class="header-btn" onclick="resetAdaptiveLang(this)">Reset</button></div>
                                <div class="setting-row"><div><div class="setting-label">Default Subtitle Signs</div><div class="setting-desc">Use the Signs/Songs subtitle as the default track instead</div></div><label class="toggle-switch"><input type="checkbox" id="setting-default-sub-signs" ${dl.muxDefaultSubSigns?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Force Default Subtitle Display</div><div class="setting-desc">Marks the default subtitle as forced so it shows automatically during playback</div></div><label class="toggle-switch"><input type="checkbox" id="setting-default-sub-forced" ${dl.muxDefaultSubForcedDisplay?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Include Fonts</div><div class="setting-desc">Embed subtitle fonts into the MKV</div></div><label class="toggle-switch"><input type="checkbox" id="setting-mux-fonts" ${dl.muxFonts?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Include Typesetting Fonts</div><div class="setting-desc">Also embed fonts used for on-screen typesetting/signs</div></div><label class="toggle-switch"><input type="checkbox" id="setting-mux-ts-fonts" ${dl.muxTypesettingFonts?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Include Episode Thumbnail</div><div class="setting-desc">Embed the episode thumbnail into the MKV as cover art</div></div><label class="toggle-switch"><input type="checkbox" id="setting-mux-cover" ${dl.muxCover?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">File Title</div><div class="setting-desc">Internal title metadata stored in the file (not the filename)</div></div><input type="text" class="form-input" id="setting-video-title" value="${escapeHtmlAttribute(dl.videoTitle||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Include Episode Description</div></div><label class="toggle-switch"><input type="checkbox" id="setting-include-desc" ${dl.includeVideoDescription?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Episode Description Language</div></div><select class="form-select" id="setting-desc-lang">${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${dl.descriptionLang===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Sync Dub Timings</div><div class="setting-desc">Align alternate dub audio to the video (only works for episodes that differ by intro length)</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sync-timing" ${dl.syncTiming?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Sync Full Quality Fallback</div><div class="setting-desc">Use full quality if sync fails</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sync-fallback" ${dl.syncTimingFullQualityFallback?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Sync HW Accel</div><div class="setting-desc">Hardware acceleration for sync (GPUs the container can access)</div></div><select class="form-select" id="setting-sync-hwaccel" data-saved="${escapeHtmlAttribute(dl.syncHwAccel||'none')}"><option value="${escapeHtmlAttribute(dl.syncHwAccel||'none')}">${escapeHtml(dl.syncHwAccel||'None')}</option></select></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Additional Options</span><span class="settings-section-desc">Extra muxing options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Additional MKVMerge Options</div></div>${renderListInput('setting-mkvmerge', dl.mkvmergeOptions, '--option')}</div>
                                <div class="setting-row"><div><div class="setting-label">Additional FFmpeg Options</div></div>${renderListInput('setting-ffmpeg', dl.ffmpegOptions, '-option')}</div>
                                <div class="setting-row"><div><div class="setting-label">Enable Encoding</div></div><label class="toggle-switch"><input type="checkbox" id="setting-encode" ${dl.encodeEnabled?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Encoding Preset</div></div><select class="form-select" id="setting-encode-preset"><option value="${escapeHtmlAttribute(dl.encodingPreset || '')}">${escapeHtml(dl.encodingPreset || 'None')}</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Custom Presets</div><div class="setting-desc">Create, edit or remove your own encoding presets</div></div><button class="header-btn" type="button" onclick="openPresetEditor()">Manage presets</button></div>
                            </div>
                        </div>
                    `;
                    // Load encoding presets after rendering so the select is populated
                    setTimeout(() => loadEncodingPresets(), 0);
                    break;
                case 'queue':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Queue Settings</span><span class="settings-section-desc">Queue behavior options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Persist Queue</div><div class="setting-desc">Always on — the queue is saved to /config so downloads and transcodes resume automatically after a container restart.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-persist-queue" checked disabled><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Auto Download</div><div class="setting-desc">Start downloads automatically</div></div><label class="toggle-switch"><input type="checkbox" id="setting-auto-download" ${q.autoDownload?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Wait for Selected Languages</div><div class="setting-desc">Only queue if all selected languages available</div></div><label class="toggle-switch"><input type="checkbox" id="setting-queue-skip-missing" ${dl.downloadOnlyWithAllSelectedDubSub?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Simultaneous Processing Jobs</div><div class="setting-desc">How many downloads may be in the mux/encode phase at once</div></div><input type="number" class="form-input" id="setting-queue-proc-jobs" value="${escapeHtmlAttribute(q.simultaneousProcessingJobs||2)}" min="1"></div>
                                <div class="setting-row"><div><div class="setting-label">Simultaneous Transcodes</div><div class="setting-desc">Max concurrent transcodes (the CPU-heavy encode step). Downloads/muxing stay parallel; only encoding is limited. Keep at 1 for software encoding; raise it for hardware encoders.</div></div><input type="number" class="form-input" id="setting-queue-transcodes" value="${escapeHtmlAttribute(q.maxSimultaneousTranscodes||1)}" min="1"></div>
                                <div class="setting-row"><div><div class="setting-label">Queue File Path</div></div><input type="text" class="form-input" id="setting-queue-path" value="${escapeHtmlAttribute(q.queueFilePath||'Cruncharr/queue.json')}"></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'history':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">History Settings</span><span class="settings-section-desc">History tracking options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Enabled</div></div><label class="toggle-switch"><input type="checkbox" id="setting-history-enabled" ${h.enabled?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Include CR Artists</div></div><label class="toggle-switch"><input type="checkbox" id="setting-cr-artists" ${h.includeCrArtists?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Remove Missing Episodes</div></div><label class="toggle-switch"><input type="checkbox" id="setting-remove-missing" ${h.removeMissingEpisodes?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Check Partial Downloads</div><div class="setting-desc">Track missing dubs/subs on downloaded episodes</div></div><label class="toggle-switch"><input type="checkbox" id="setting-history-partial" ${h.checkPartialDownloads!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><label class="setting-label" for="setting-count-sonarr">Count Sonarr</label><div class="setting-desc">Include episodes with files in Sonarr in History’s available counts.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-count-sonarr" ${h.countSonarr ? 'checked' : ''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">History Language</div></div><select class="form-select" id="setting-history-lang">${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${h.lang===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Auto Refresh Interval (minutes)</div><div class="setting-desc">Legacy bulk refresh of ALL History series. 0 disables this. Use the Scheduler tab for individual show subscriptions.</div></div><input type="number" class="form-input" id="setting-history-interval" value="${escapeHtmlAttribute(h.autoRefreshIntervalMinutes||0)}" min="0"></div>
                                <div class="setting-row"><div><div class="setting-label">Auto Refresh Mode</div><div class="setting-desc">Fast New Releases checks Crunchyroll's release feed; the other modes refresh tracked History series.</div></div><select class="form-select" id="setting-history-mode"><option value="0" ${h.autoRefreshMode===0?'selected':''}>Default All</option><option value="1" ${h.autoRefreshMode===1?'selected':''}>With Missing Episodes</option><option value="50" ${h.autoRefreshMode===50?'selected':''}>Fast New Releases</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Bulk-Add Missing History Episodes</div><div class="setting-desc">After each legacy bulk refresh, queue missing episodes from ALL History series using season/series language overrides. Enable Queue → Auto Download if they should start without manual approval.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-history-auto-add" ${h.autoRefreshAddToQueue!==false?'checked':''}><span class="toggle-slider"></span></label></div>

                            </div>
                        </div>
                    `;
                    break;
                case 'sonarr':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Sonarr Settings</span><span class="settings-section-desc">Sonarr integration</span></div>
                            <div class="settings-section-body">
                                <div id="sonarr-disabled-banner" class="notice error" ${s.enabled ? 'hidden' : ''}>
                                    <strong>Sonarr is disabled.</strong> The settings below — including <em>Use TVDB Numbering</em> — do nothing until you enable Sonarr, fill in Host / Port / API Key, and <em>Test connection</em> succeeds. With Sonarr off, filenames use Crunchyroll's own numbering and titles.
                                </div>
                                <div class="setting-row"><div><div class="setting-label">Enabled</div><div class="setting-desc">Connect to a Sonarr server so the options below can use its data</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sonarr-enabled" ${s.enabled?'checked':''} onchange="updateSonarrGating()"><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Host</div></div><input type="text" class="form-input" id="setting-sonarr-host" value="${escapeHtmlAttribute(s.host||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Port</div></div><input type="number" class="form-input" id="setting-sonarr-port" value="${escapeHtmlAttribute(s.port||0)}"></div>
                                <div class="setting-row"><div><div class="setting-label">API Key</div></div><input type="text" class="form-input" id="setting-sonarr-apikey" value="${escapeHtmlAttribute(s.apiKey||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Use SSL</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sonarr-ssl" ${s.useSsl?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">URL Base</div></div><input type="text" class="form-input" id="setting-sonarr-urlbase" value="${escapeHtmlAttribute(s.urlBase||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Register Cruncharr Downloads in Sonarr</div><div class="setting-desc">Add the series before downloading and submit completed files for import. Newly added series start unmonitored, with no automatic search.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sonarr-auto-add" ${s.autoAddSeries!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Use Sonarr without Premium</div><div class="setting-desc">Send selected episodes to Sonarr when Crunchyroll Premium is unavailable. Sonarr monitors and searches those episodes using its configured sources.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sonarr-guest-search" ${s.searchWithoutPremium!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Turn Off Sonarr Monitoring for Premium Requests</div><div class="setting-desc">Also turn off monitoring for an existing show while Cruncharr supplies it, and for each episode while it waits in the Cruncharr queue. An episode is monitored again once its file is imported, or if its download fails or is removed. Downloads already queued in Sonarr are unaffected.</div></div><label class="toggle-switch"><input type="checkbox" id="setting-sonarr-unmonitor" ${s.unmonitorPremiumRequests!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Quality Profile for New Sonarr Series</div><div class="setting-desc">Automatic uses the most common profile in the current Sonarr library.</div></div><select class="form-select" id="setting-sonarr-profile"><option value="${Number(s.qualityProfileId)||0}">${s.qualityProfileId?'Saved profile':'Automatic'}</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Root Folder for New Sonarr Series</div><div class="setting-desc">Automatic uses the folder containing the most existing Sonarr series.</div></div><select class="form-select" id="setting-sonarr-root"><option value="${escapeHtmlAttribute(s.rootFolderPath||'')}">${escapeHtml(s.rootFolderPath||'Automatic')}</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Cruncharr Download Folder as Seen by Sonarr</div><div class="setting-desc">Leave blank when both apps see the same paths. Otherwise enter Sonarr's path to Cruncharr's download folder. Imports copy files into Sonarr's library.</div></div><input class="form-input" id="setting-sonarr-download-path" value="${escapeHtmlAttribute(s.downloadPath||'')}" placeholder="Same path in both apps"></div>
                                <div class="setting-row" id="sonarr-numbering-row"><div><div class="setting-label">Use Sonarr Naming / TVDB Numbering</div><div class="setting-desc">Use the matched Sonarr series path/title, naming replacements, season-folder format, TVDB season/episode numbers, and Sonarr episode title. If a saved Sonarr match is temporarily unavailable, the download retries instead of writing a differently named fallback. <span id="sonarr-numbering-warn" class="text-error" ${s.enabled ? 'hidden' : ''}>Requires Sonarr to be enabled and connected above.</span></div></div><label class="toggle-switch"><input type="checkbox" id="setting-sonarr-numbering" ${s.useSonarrNumbering?'checked':''} ${s.enabled?'':'disabled'}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Connection</div><div class="setting-desc">Verify host, port and API key against your Sonarr server</div></div><button class="header-btn" id="sonarr-test-btn" onclick="testSonarrConnection()">Test connection</button></div>
                                <div class="setting-row" id="sonarr-test-result" style="display:none;"><div id="sonarr-test-msg" class="info-line"></div></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Sonarr Requests</span><span class="settings-section-desc">Import progress of the shows Cruncharr sent to Sonarr</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div class="setting-desc">Counts are Sonarr's files out of its episodes for each show.</div><button class="header-btn" onclick="loadSonarrRequestSettings()">${icon('refresh')} Refresh status</button></div>
                                <div id="sonarr-request-status" class="row-list" role="status"><div class="setting-note">Loading Sonarr request status…</div></div>
                            </div>
                        </div>
                    `;
                    void loadSonarrRequestSettings();
                    break;
                case 'notifications':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Webhook Configuration</span><span class="settings-section-desc">Configure webhook notifications</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Webhook URL</div></div><input type="text" class="form-input" id="setting-webhook-url" value="${escapeHtmlAttribute(n.webhookUrl||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Webhook Enabled</div></div><label class="toggle-switch"><input type="checkbox" id="setting-webhook-enabled" ${n.webhookEnabled?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Webhook Method</div></div><select class="form-select" id="setting-webhook-method"><option value="POST" ${n.webhookMethod==='POST'?'selected':''}>POST</option><option value="GET" ${n.webhookMethod==='GET'?'selected':''}>GET</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Webhook Content-Type</div></div><input type="text" class="form-input" id="setting-webhook-ct" value="${escapeHtmlAttribute(n.webhookContentType||'application/json')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Webhook Headers</div><div class="setting-desc">One header per line (Key: Value)</div></div><textarea class="form-input" id="setting-webhook-headers" rows="3">${escapeHtml(n.webhookHeaders?Object.entries(n.webhookHeaders).map(([k,v])=>k+': '+v).join('\n'):'')}</textarea></div>
                                <div class="setting-row"><div><div class="setting-label">Webhook Body Template</div></div><textarea class="form-input" id="setting-webhook-body" rows="3">${escapeHtml(n.webhookBodyTemplate||'')}</textarea></div>
                                <div class="setting-row"><div><div class="setting-label">Connection</div><div class="setting-desc">Send a test message to the webhook URL</div></div><button class="header-btn" onclick="testWebhook()">Test webhook</button></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Notification Events</span><span class="settings-section-desc">Select events to trigger webhook</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Queue Finished</div></div><label class="toggle-switch"><input type="checkbox" id="setting-notify-queue-finished" ${n.notifyQueueFinished?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Download Finished</div></div><label class="toggle-switch"><input type="checkbox" id="setting-notify-download-finished" ${n.notifyDownloadFinished?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Download Failed</div></div><label class="toggle-switch"><input type="checkbox" id="setting-notify-download-failed" ${n.notifyDownloadFailed?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Update Available</div></div><label class="toggle-switch"><input type="checkbox" id="setting-notify-update-available" ${n.notifyUpdateAvailable?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'proxy':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Proxy Settings</span><span class="settings-section-desc">Configure proxy connection</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Enabled</div></div><label class="toggle-switch"><input type="checkbox" id="setting-proxy-enabled" ${p.enabled?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Proxy All Traffic</div><div class="setting-desc">Off = only Crunchyroll traffic uses the proxy</div></div><label class="toggle-switch"><input type="checkbox" id="setting-proxy-all-traffic" ${p.allTraffic!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">SOCKS Proxy</div></div><label class="toggle-switch"><input type="checkbox" id="setting-proxy-socks" ${p.socks?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Host</div></div><input type="text" class="form-input" id="setting-proxy-host" value="${escapeHtmlAttribute(p.host||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Port</div></div><input type="number" class="form-input" id="setting-proxy-port" value="${escapeHtmlAttribute(p.port||0)}"></div>
                                <div class="setting-row"><div><div class="setting-label">Username</div></div><input type="text" class="form-input" id="setting-proxy-user" value="${escapeHtmlAttribute(p.username||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Password</div></div><input type="password" class="form-input" id="setting-proxy-pass" value="${escapeHtmlAttribute(p.password||'')}"></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'flaresolverr':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">FlareSolverr Settings</span><span class="settings-section-desc">Cloudflare bypass configuration</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Enabled</div></div><label class="toggle-switch"><input type="checkbox" id="setting-flare-enabled" ${f.enabled?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Host</div></div><input type="text" class="form-input" id="setting-flare-host" value="${escapeHtmlAttribute(f.host||'localhost')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Port</div></div><input type="number" class="form-input" id="setting-flare-port" value="${escapeHtmlAttribute(f.port||0)}"></div>
                                <div class="setting-row"><div><div class="setting-label">Use SSL</div></div><label class="toggle-switch"><input type="checkbox" id="setting-flare-ssl" ${f.useSsl?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'calendar':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Calendar Settings</span><span class="settings-section-desc">Calendar display options</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Calendar Language</div></div><select class="form-select" id="setting-cal-lang">${CALENDAR_LANG_OPTIONS.map(o=>`<option value="${o.value}" ${(cal.language||'').toLowerCase()===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Dub Filter</div><div class="setting-desc">Only show episodes with this audio language</div></div><select class="form-select" id="setting-cal-dub-filter"><option value="none" ${(!cal.dubFilter||cal.dubFilter==='none'||cal.dubFilter==='dubbed'||cal.dubFilter==='subbed')?'selected':''}>All Languages</option>${LANG_OPTIONS.map(o=>`<option value="${o.value}" ${cal.dubFilter===o.value?'selected':''}>${o.label}</option>`).join('')}</select></div>
                                <div class="setting-row"><div><div class="setting-label">Hide Dubs</div></div><label class="toggle-switch"><input type="checkbox" id="setting-cal-hide-dubs" ${cal.hideDubs?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Show History Marks</div><div class="setting-desc">Mark calendar episodes that are in your history</div></div><label class="toggle-switch"><input type="checkbox" id="setting-cal-history-mark" ${cal.showHistoryMark!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Add Download Settings</span><span class="settings-section-desc">Add Download tab behavior</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Add Search Results to History</div></div><label class="toggle-switch"><input type="checkbox" id="setting-ad-search-history" ${ad.searchAddToHistory!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                                <div class="setting-row"><div><div class="setting-label">Single Episode Instant Add</div><div class="setting-desc">Add single-episode URLs to the queue immediately</div></div><label class="toggle-switch"><input type="checkbox" id="setting-ad-instant-add" ${ad.singleEpisodeInstantAdd!==false?'checked':''}><span class="toggle-slider"></span></label></div>
                            </div>
                        </div>
                    `;
                    break;
                case 'appearance':
                    content.innerHTML = `
                        <div class="settings-section">
                            <div class="settings-section-header"><span class="settings-section-title">Appearance Settings</span><span class="settings-section-desc">Customize the UI</span></div>
                            <div class="settings-section-body">
                                <div class="setting-row"><div><div class="setting-label">Theme</div></div><select class="form-select" id="setting-theme" onchange="if(config){config.appearance=config.appearance||{};config.appearance.theme=this.value;applyTheme();}"><option value="System" ${a.theme==='System'?'selected':''}>System</option><option value="Dark" ${a.theme==='Dark'?'selected':''}>Dark</option><option value="Light" ${a.theme==='Light'?'selected':''}>Light</option><option value="Cinematic" ${a.theme==='Cinematic'?'selected':''}>Cinematic</option><option value="AMOLED" ${a.theme==='AMOLED'?'selected':''}>AMOLED</option><option value="Nebula" ${a.theme==='Nebula'?'selected':''}>Nebula</option><option value="Seerr" ${a.theme==='Seerr'?'selected':''}>Seerr</option><option value="Sonarr" ${a.theme==='Sonarr'?'selected':''}>Sonarr</option></select></div>
                                <div class="setting-row"><div><div class="setting-label">Accent Color</div></div><input type="color" class="form-input" id="setting-accent" value="${escapeHtmlAttribute(a.accentColor||'#F47521')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Background Image Path</div><div class="setting-desc">JPG, PNG, WebP or GIF file inside the container (for example /config/background.jpg).</div></div><input type="text" class="form-input" id="setting-bg-path" value="${escapeHtmlAttribute(a.backgroundImagePath||'')}"></div>
                                <div class="setting-row"><div><div class="setting-label">Background Opacity</div></div><input type="number" class="form-input" id="setting-bg-opacity" value="${escapeHtmlAttribute(a.backgroundImageOpacity ?? 0.5)}" min="0" max="1" step="0.1"></div>
                                <div class="setting-row"><div><div class="setting-label">Background Blur Radius</div></div><input type="number" class="form-input" id="setting-bg-blur" value="${escapeHtmlAttribute(a.backgroundImageBlurRadius ?? 10)}" min="0"></div>
                            </div>
                        </div>
                    `;
                    break;
            }
        }

        // ================== API / ACTIONS ==================
        let fetchConfigRetryCount = 0;
        let configLoadErrorShown = false;
        const MAX_FETCH_CONFIG_RETRIES = 5;
        
        async function fetchConfig() {
            try {
                const wasEmpty = !config || Object.keys(config).length === 0;
                const controller = new AbortController();
                const timeoutId = setTimeout(() => controller.abort(), 10000);
                const res = await fetch('/api/v1/config', { signal: controller.signal });
                clearTimeout(timeoutId);
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                config = await res.json();
                applyTheme();
                updateConnectionStatus(true);
                fetchConfigRetryCount = 0;
                // The saved config could not be loaded: these are defaults and saving is refused.
                if (config.loadError && !configLoadErrorShown) {
                    configLoadErrorShown = true;
                    showToast(config.loadError, 'error');
                }
                if (wasEmpty && ['downloads', 'add-download', 'calendar'].includes(currentPage)) {
                    loadPage(currentPage);
                }
            } catch (e) {
                console.error('Failed to load config:', e);
                updateConnectionStatus(false);
                fetchConfigRetryCount++;
                if (fetchConfigRetryCount <= MAX_FETCH_CONFIG_RETRIES) {
                    showToast('Failed to load settings. Retrying...', 'error');
                }
                if (fetchConfigRetryCount < MAX_FETCH_CONFIG_RETRIES) {
                    setTimeout(fetchConfig, FETCH_CONFIG_RETRY_DELAY_MS);
                }
            }
        }

        // Named themes -> data-theme attribute. "Dark" is the default :root (no attr).
        // "System" sets data-theme="system" and lets CSS follow prefers-color-scheme.
        const THEME_ATTR = { 'System': 'system', 'Light': 'light', 'AMOLED': 'amoled', 'Cinematic': 'cinematic', 'Nebula': 'nebula', 'Seerr': 'seerr', 'Sonarr': 'sonarr' };
        const CUSTOM_ACCENT_TOKENS = ['--accent', '--title-color', '--accent-soft', '--accent-fill', '--accent-fill-hover', '--accent-grad', '--on-accent'];
        function applyTheme() {
            const theme = config?.appearance?.theme || 'System';
            const attr = THEME_ATTR[theme];
            if (attr) {
                document.documentElement.setAttribute('data-theme', attr);
            } else {
                document.documentElement.removeAttribute('data-theme'); // Dark = default
            }

            // Apply a genuinely custom accent color. The picker defaults to #F47521
            // (Crunchyroll orange); treat that (and empty) as "no custom accent" so it does
            // NOT override a theme that defines its own accent (e.g. Seerr/Nebula's indigo).
            // Always clear first so switching back to a theme restores its accent.
            const appearance = config?.appearance || {};
            let background = document.getElementById('custom-background');
            if (!background) {
                background = document.createElement('img'); background.id = 'custom-background';
                background.alt = ''; background.setAttribute('aria-hidden', 'true');
                document.body.prepend(background);
            }
            background.style.display = appearance.backgroundImagePath ? 'block' : 'none';
            if (appearance.backgroundImagePath) {
                const src = '/api/v1/config/background?path=' + encodeURIComponent(appearance.backgroundImagePath);
                if (background.dataset.source !== src) {
                    const replacement = document.createElement('img');
                    replacement.id = 'custom-background'; replacement.alt = '';
                    replacement.setAttribute('aria-hidden', 'true'); replacement.dataset.source = src;
                    if (readLocalStorage('cruncharrApiKey')) {
                        replacement.dataset.authSrc = src; replacement.src = TRANSPARENT_IMAGE;
                    } else replacement.src = src;
                    background.replaceWith(replacement); background = replacement;
                }
                background.style.opacity = appearance.backgroundImageOpacity ?? 0.5;
                background.style.filter = `blur(${appearance.backgroundImageBlurRadius ?? 10}px)`;
            }
            // A custom accent also recolours the tokens derived from it (fills, gradient);
            // setting only --accent left them in the theme's own colour.
            const accentColor = config?.appearance?.accentColor;
            const rootStyle = document.documentElement.style;
            for (const name of CUSTOM_ACCENT_TOKENS) rootStyle.removeProperty(name);
            const rgb = /^#([0-9a-f]{6})$/i.test(accentColor || '') && accentColor.toUpperCase() !== '#F47521'
                ? [0, 2, 4].map(i => parseInt(accentColor.slice(1 + i, 3 + i), 16)) : null;
            if (rgb) {
                const alpha = a => `rgba(${rgb.join(', ')}, ${a})`;
                rootStyle.setProperty('--accent', accentColor);
                rootStyle.setProperty('--title-color', accentColor);
                rootStyle.setProperty('--accent-soft', alpha(0.16));
                rootStyle.setProperty('--accent-fill', accentColor);
                rootStyle.setProperty('--accent-fill-hover', alpha(0.85));
                rootStyle.setProperty('--accent-grad', `linear-gradient(135deg, ${accentColor}, ${alpha(0.78)})`);
                // Black or white text on the accent, whichever reads better (WCAG relative luminance).
                const [r, g, b] = rgb.map(c => { c /= 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
                rootStyle.setProperty('--on-accent', 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.179 ? '#0a0a0a' : '#ffffff');
            }
        }
        
        // React to system theme changes (CSS handles the swap via prefers-color-scheme).
        window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
            if (config?.appearance?.theme === 'System') applyTheme();
        });

        // Helper: safely read a form field value only if the element exists
        function getFieldValue(id, parser) {
            const el = document.getElementById(id);
            if (!el) return undefined;
            if (parser === 'bool') return el.checked;
            if (parser === 'int') {
                const n = parseInt(el.value);
                return isNaN(n) ? undefined : n;
            }
            if (parser === 'float') {
                const n = parseFloat(el.value);
                return isNaN(n) ? undefined : n;
            }
            return el.value;
        }

        async function saveSettings() {
            if (settingsTab === 'scheduler') return saveSchedulerSettings();
            const invalid = document.querySelector('#settings-content input:invalid');
            if (invalid) { invalid.reportValidity(); return false; }
            let newConfig = {};
            
            switch(settingsTab) {
                case 'general': {
                    const g = {};
                    const logMode = getFieldValue('setting-log-mode', 'bool');
                    if (logMode !== undefined) g.logMode = logMode;
                    const removeFinished = getFieldValue('setting-remove-finished', 'bool');
                    if (removeFinished !== undefined) g.removeFinishedDownload = removeFinished;
                    const tokenPath = getFieldValue('setting-token-path');
                    if (tokenPath !== undefined) g.tokenFilePath = tokenPath;
                    if (Object.keys(g).length) newConfig.general = g;
                    break;
                }
                    
                case 'crunchyroll': {
                    const cr = {};
                    const markWatched = getFieldValue('setting-mark-watched', 'bool');
                    if (markWatched !== undefined) cr.markAsWatched = markWatched;
                    
                    const dl = {};
                    const dubLangs = getMultiSelect('setting-dub-langs');
                    dl.dubLanguages = dubLangs;
                    const dlAd = getFieldValue('setting-dl-ad', 'bool');
                    if (dlAd !== undefined) dl.downloadDescriptionAudio = dlAd;
                    const dlMulti = getFieldValue('setting-download-multi-dub', 'bool');
                    if (dlMulti !== undefined) dl.downloadMultipleDubs = dlMulti;
                    const firstDub = getFieldValue('setting-first-dub', 'bool');
                    if (firstDub !== undefined) dl.downloadFirstAvailableDub = firstDub;
                    const hardSub = getFieldValue('setting-hard-sub');
                    if (hardSub !== undefined && hardSub !== '') dl.hardSubLang = hardSub;
                    const hardFallback = getFieldValue('setting-hard-fallback', 'bool');
                    if (hardFallback !== undefined) dl.hardSubRawFallback = hardFallback;
                    const softSubs = getMultiSelect('setting-soft-subs');
                    dl.softSubs = softSubs;
                    const scaledBorder = getFieldValue('setting-scaled-border');
                    if (scaledBorder !== undefined) dl.subsAddScaledBorder = scaledBorder;
                    const signsForced = getFieldValue('setting-signs-forced', 'bool');
                    if (signsForced !== undefined) dl.signsSubsAsForced = signsForced;
                    const ccHi = getFieldValue('setting-cc-hi', 'bool');
                    if (ccHi !== undefined) dl.ccSubsMuxingFlag = ccHi;
                    const ccConvert = getFieldValue('setting-cc-convert', 'bool');
                    if (ccConvert !== undefined) dl.convertVttToAss = ccConvert;
                    const ccFont = getFieldValue('setting-cc-font');
                    if (ccFont !== undefined) dl.ccSubsFont = ccFont;
                    const includeSigns = getFieldValue('setting-include-signs', 'bool');
                    if (includeSigns !== undefined) dl.includeSignsSubs = includeSigns;
                    const includeCc = getFieldValue('setting-include-cc', 'bool');
                    if (includeCc !== undefined) dl.includeCcSubs = includeCc;
                    const subsDup = getFieldValue('setting-subs-dup', 'bool');
                    if (subsDup !== undefined) dl.subsDownloadDuplicate = subsDup;
                    const fixCcc = getFieldValue('setting-fix-ccc', 'bool');
                    if (fixCcc !== undefined) dl.fixCccSubtitles = fixCcc;
                    const skipSubs = getFieldValue('setting-skip-subs', 'bool');
                    if (skipSubs !== undefined) dl.skipSubs = skipSubs;
                    const ccTag = getFieldValue('setting-cc-tag');
                    if (ccTag !== undefined && ccTag !== '') dl.ccTag = ccTag;

                    if (Object.keys(cr).length) newConfig.crunchyroll = cr;
                    if (Object.keys(dl).length) newConfig.download = dl;
                    break;
                }
                    
                case 'download': {
                    const dl = {};
                    const outDir = getFieldValue('setting-output-dir');
                    if (outDir !== undefined) dl.outputDirectory = outDir;
                    const organizeFolders = document.getElementById('setting-organize-folders');
                    if (organizeFolders) dl.organizeIntoFolders = organizeFolders.checked;
                    const tempDir = getFieldValue('setting-temp-dir');
                    if (tempDir !== undefined) dl.tempDirectory = tempDir;
                    const useTemp = getFieldValue('setting-use-temp', 'bool');
                    if (useTemp !== undefined) dl.useTempFolder = useTemp;
                    const tempMemoryLimit = getFieldValue('setting-temp-memory-limit', 'float');
                    if (tempMemoryLimit !== undefined) dl.tempMemoryLimitGb = tempMemoryLimit;
                    const partSize = getFieldValue('setting-part-size', 'int');
                    if (partSize !== undefined) dl.partSize = partSize;
                    const downloadDelay = getFieldValue('setting-download-delay', 'int');
                    if (downloadDelay !== undefined) dl.downloadDelaySeconds = downloadDelay;
                    const delayDubBased = getFieldValue('setting-download-delay-dub-based', 'bool');
                    if (delayDubBased !== undefined) dl.downloadDelayUseDubBased = delayDubBased;
                    const cooldown = getFieldValue('setting-cooldown', 'int');
                    if (cooldown !== undefined) dl.cooldownDelaySeconds = cooldown;
                    const concurrent = getFieldValue('setting-concurrent', 'int');
                    if (concurrent !== undefined) dl.simultaneousDownloads = concurrent;
                    const procJobs = getFieldValue('setting-proc-jobs', 'int');
                    if (procJobs !== undefined) dl.simultaneousProcessingJobs = procJobs;
                    const speedLimit = getFieldValue('setting-speed-limit', 'int');
                    if (speedLimit !== undefined) dl.downloadSpeedLimit = speedLimit;
                    const speedBits = getFieldValue('setting-speed-bits', 'bool');
                    if (speedBits !== undefined) dl.downloadSpeedInBits = speedBits;
                    const retry = getFieldValue('setting-retry', 'int');
                    if (retry !== undefined) dl.retryAttempts = retry;
                    const retryDelay = getFieldValue('setting-retry-delay', 'int');
                    if (retryDelay !== undefined) dl.retryDelay = retryDelay;
                    const rateLimitDelay = getFieldValue('setting-rate-limit-delay', 'int');
                    if (rateLimitDelay !== undefined) dl.playbackRateLimitRetryDelaySeconds = rateLimitDelay;
                    const retryMax = getFieldValue('setting-retry-max-delay', 'int');
                    if (retryMax !== undefined) dl.retryMaxDelaySeconds = retryMax;
                    const newMethod = getFieldValue('setting-new-method', 'bool');
                    if (newMethod !== undefined) dl.downloadMethodeNew = newMethod;
                    const replaceExisting = getFieldValue('setting-replace-existing', 'bool');
                    if (replaceExisting !== undefined) dl.replaceExistingFiles = replaceExisting;
                    const qualityVideo = getFieldValue('setting-quality-video');
                    if (qualityVideo !== undefined) dl.qualityVideo = qualityVideo;
                    const qualityAudio = getFieldValue('setting-quality-audio');
                    if (qualityAudio !== undefined) dl.qualityAudio = qualityAudio;
                    const dlVideoEvery = getFieldValue('setting-dl-video-every', 'bool');
                    if (dlVideoEvery !== undefined) dl.dlVideoOnce = !dlVideoEvery;
                    const keepSeparate = getFieldValue('setting-keep-separate', 'bool');
                    if (keepSeparate !== undefined) dl.keepDubsSeparate = keepSeparate;
                    const keepAdSeparate = getFieldValue('setting-keep-ad-separate', 'bool');
                    if (keepAdSeparate !== undefined) dl.keepAudioDescriptionsSeparate = keepAdSeparate;
                    const downloadVideo = getFieldValue('setting-dl-video', 'bool');
                    if (downloadVideo !== undefined) dl.noVideo = !downloadVideo;
                    const downloadAudio = getFieldValue('setting-dl-audio', 'bool');
                    if (downloadAudio !== undefined) dl.noAudio = !downloadAudio;
                    const chapters = getFieldValue('setting-chapters', 'bool');
                    if (chapters !== undefined) dl.includeChapters = chapters;
                    // (Skip Missing Languages lives on the Queue tab as setting-queue-skip-missing.)
                    const defaultVideo = getFieldValue('setting-default-video');
                    if (defaultVideo !== undefined) dl.defaultVideo = defaultVideo;
                    
                    if (Object.keys(dl).length) newConfig.download = dl;
                    
                    // Stream endpoints (rendered in Download tab, stored in crunchyroll section)
                    const crStream = {};
                    const ep1 = getFieldValue('setting-stream-endpoint');
                    if (ep1 !== undefined) crStream.endpoint = ep1;
                    const useDef1 = getFieldValue('setting-stream-use-default', 'bool');
                    if (useDef1 !== undefined) crStream.useDefault = useDef1;
                    // When "Use Default" is on, the disabled inputs just echo server defaults -
                    // persisting them (especially the sanitized empty authorization) would wipe
                    // any custom values stored server-side
                    if (useDef1 === false) {
                        const auth1 = getFieldValue('setting-stream-auth');
                        if (auth1) crStream.authorization = auth1;
                        const ua1 = getFieldValue('setting-stream-ua');
                        if (ua1 !== undefined) crStream.userAgent = ua1;
                        const dt1 = getFieldValue('setting-stream-device-type');
                        if (dt1 !== undefined) crStream.deviceType = dt1;
                        const dn1 = getFieldValue('setting-stream-device-name');
                        if (dn1 !== undefined) crStream.deviceName = dn1;
                    }
                    const vid1 = getFieldValue('setting-stream-video', 'bool');
                    if (vid1 !== undefined) crStream.video = vid1;
                    const aud1 = getFieldValue('setting-stream-audio', 'bool');
                    if (aud1 !== undefined) crStream.audio = aud1;
                    
                    const crStreamSecondary = {};
                    const ep2 = getFieldValue('setting-stream-endpoint-2');
                    if (ep2 !== undefined) crStreamSecondary.endpoint = ep2;
                    const useDef2 = getFieldValue('setting-stream-use-default-2', 'bool');
                    if (useDef2 !== undefined) crStreamSecondary.useDefault = useDef2;
                    if (useDef2 === false) {
                        const auth2 = getFieldValue('setting-stream-auth-2');
                        if (auth2) crStreamSecondary.authorization = auth2;
                        const ua2 = getFieldValue('setting-stream-ua-2');
                        if (ua2 !== undefined) crStreamSecondary.userAgent = ua2;
                        const dt2 = getFieldValue('setting-stream-device-type-2');
                        if (dt2 !== undefined) crStreamSecondary.deviceType = dt2;
                        const dn2 = getFieldValue('setting-stream-device-name-2');
                        if (dn2 !== undefined) crStreamSecondary.deviceName = dn2;
                    }
                    const vid2 = getFieldValue('setting-stream-video-2', 'bool');
                    if (vid2 !== undefined) crStreamSecondary.video = vid2;
                    const aud2 = getFieldValue('setting-stream-audio-2', 'bool');
                    if (aud2 !== undefined) crStreamSecondary.audio = aud2;
                    
                    const crUpdate = {};
                    if (Object.keys(crStream).length) crUpdate.streamEndpoint = crStream;
                    if (Object.keys(crStreamSecondary).length) crUpdate.streamEndpointSecondary = crStreamSecondary;
                    if (Object.keys(crUpdate).length) newConfig.crunchyroll = crUpdate;
                    break;
                }
                    
                case 'filename': {
                    const dl = {};
                    const filename = getFieldValue('setting-filename');
                    if (filename !== undefined) dl.filename = filename;
                    const filenameTemplate = getFieldValue('setting-filename-template');
                    if (filenameTemplate !== undefined) dl.filenameTemplate = filenameTemplate;
                    const whitespaceSub = getFieldValue('setting-whitespace-sub');
                    if (whitespaceSub !== undefined) dl.filenameWhitespaceSubstitute = whitespaceSub;
                    const leadingNums = getFieldValue('setting-leading-zeros', 'int');
                    if (leadingNums !== undefined) dl.leadingNumbers = leadingNums;
                    if (Object.keys(dl).length) newConfig.download = dl;
                    break;
                }
                    
                case 'muxing': {
                    const dl = {};
                    const defaultVideo = getFieldValue('setting-default-video');
                    if (defaultVideo !== undefined) dl.defaultVideo = defaultVideo;
                    const defaultAudio = getFieldValue('setting-default-audio');
                    if (defaultAudio !== undefined) dl.defaultAudio = defaultAudio;
                    const syncDefaultsProfile = getFieldValue('setting-sync-defaults-profile', 'bool');
                    if (syncDefaultsProfile !== undefined) dl.syncDefaultsFromProfile = syncDefaultsProfile;
                    const defaultSub = getFieldValue('setting-default-sub');
                    if (defaultSub !== undefined) dl.defaultSub = defaultSub;
                    const skipMux = getFieldValue('setting-skip-mux', 'bool');
                    if (skipMux !== undefined) dl.skipMuxing = skipMux;
                    const muxMp4 = getFieldValue('setting-mux-mp4', 'bool');
                    if (muxMp4 !== undefined) dl.muxMp4 = muxMp4;
                    const muxMp3 = getFieldValue('setting-mux-mp3', 'bool');
                    if (muxMp3 !== undefined) dl.muxAudioOnlyToMp3 = muxMp3;
                    const skipSubMux = getFieldValue('setting-skip-sub-mux', 'bool');
                    if (skipSubMux !== undefined) dl.skipSubMux = skipSubMux;
                    const muxFonts = getFieldValue('setting-mux-fonts', 'bool');
                    if (muxFonts !== undefined) dl.muxFonts = muxFonts;
                    const muxTsFonts = getFieldValue('setting-mux-ts-fonts', 'bool');
                    if (muxTsFonts !== undefined) dl.muxTypesettingFonts = muxTsFonts;
                    const muxCover = getFieldValue('setting-mux-cover', 'bool');
                    if (muxCover !== undefined) dl.muxCover = muxCover;
                    const videoTitle = getFieldValue('setting-video-title');
                    if (videoTitle !== undefined) dl.videoTitle = videoTitle;
                    const includeDesc = getFieldValue('setting-include-desc', 'bool');
                    if (includeDesc !== undefined) dl.includeVideoDescription = includeDesc;
                    const descLang = getFieldValue('setting-desc-lang');
                    if (descLang !== undefined) dl.descriptionLang = descLang;
                    const muxDefaultSubSigns = getFieldValue('setting-default-sub-signs', 'bool');
                    if (muxDefaultSubSigns !== undefined) dl.muxDefaultSubSigns = muxDefaultSubSigns;
                    const muxDefaultSubForced = getFieldValue('setting-default-sub-forced', 'bool');
                    if (muxDefaultSubForced !== undefined) dl.muxDefaultSubForcedDisplay = muxDefaultSubForced;
                    const syncTiming = getFieldValue('setting-sync-timing', 'bool');
                    if (syncTiming !== undefined) dl.syncTiming = syncTiming;
                    const syncFallback = getFieldValue('setting-sync-fallback', 'bool');
                    if (syncFallback !== undefined) dl.syncTimingFullQualityFallback = syncFallback;
                    const syncHwAccel = getFieldValue('setting-sync-hwaccel');
                    if (syncHwAccel !== undefined) dl.syncHwAccel = syncHwAccel;
                    // Always send the lists when the inputs are present so removing all entries works
                    if (document.getElementById('setting-mkvmerge')) dl.mkvmergeOptions = getListInput('setting-mkvmerge');
                    if (document.getElementById('setting-ffmpeg')) dl.ffmpegOptions = getListInput('setting-ffmpeg');
                    const encode = getFieldValue('setting-encode', 'bool');
                    if (encode !== undefined) dl.encodeEnabled = encode;
                    const encodePreset = getFieldValue('setting-encode-preset');
                    if (encodePreset !== undefined) dl.encodingPreset = encodePreset;
                    if (Object.keys(dl).length) newConfig.download = dl;
                    break;
                }
                    
                case 'queue': {
                    const q = {};
                    const persist = getFieldValue('setting-persist-queue', 'bool');
                    if (persist !== undefined) q.persistQueue = persist;
                    const autoDl = getFieldValue('setting-auto-download', 'bool');
                    if (autoDl !== undefined) q.autoDownload = autoDl;
                    const procJobs = getFieldValue('setting-queue-proc-jobs', 'int');
                    if (procJobs !== undefined) q.simultaneousProcessingJobs = procJobs;
                    const transcodes = getFieldValue('setting-queue-transcodes', 'int');
                    if (transcodes !== undefined) q.maxSimultaneousTranscodes = transcodes;
                    const queuePath = getFieldValue('setting-queue-path');
                    if (queuePath !== undefined) q.queueFilePath = queuePath;
                    if (Object.keys(q).length) newConfig.queue = q;
                    // These two belong to the download section of the backend config,
                    // even though they're shown on the Queue tab
                    const dlq = {};
                    const skipMissing = getFieldValue('setting-queue-skip-missing', 'bool');
                    if (skipMissing !== undefined) dlq.downloadOnlyWithAllSelectedDubSub = skipMissing;
                    if (Object.keys(dlq).length) newConfig.download = dlq;
                    break;
                }
                    
                case 'calendar':
                    newConfig.calendar = {
                        language: document.getElementById('setting-cal-lang')?.value || 'en-us',
                        dubFilter: document.getElementById('setting-cal-dub-filter')?.value || 'none',
                        hideDubs: document.getElementById('setting-cal-hide-dubs')?.checked || false,
                        showHistoryMark: document.getElementById('setting-cal-history-mark')?.checked ?? true
                    };
                    newConfig.addDownload = {
                        searchAddToHistory: document.getElementById('setting-ad-search-history')?.checked ?? true,
                        singleEpisodeInstantAdd: document.getElementById('setting-ad-instant-add')?.checked ?? true,
                    };
                    break;
                    
                case 'history': {
                    // Mode 0 ("Default All") is a valid value - don't let || swallow it
                    const histMode = parseInt(document.getElementById('setting-history-mode')?.value);
                    newConfig.history = {
                        enabled: document.getElementById('setting-history-enabled')?.checked ?? true,
                        includeCrArtists: document.getElementById('setting-cr-artists')?.checked || false,
                        removeMissingEpisodes: document.getElementById('setting-remove-missing')?.checked ?? true,
                        checkPartialDownloads: document.getElementById('setting-history-partial')?.checked ?? true,
                        countSonarr: document.getElementById('setting-count-sonarr')?.checked ?? false,
                        lang: document.getElementById('setting-history-lang')?.value || 'en-US',
                        autoRefreshIntervalMinutes: parseInt(document.getElementById('setting-history-interval')?.value) || 0,
                        autoRefreshMode: isNaN(histMode) ? 0 : histMode,
                        autoRefreshAddToQueue: document.getElementById('setting-history-auto-add')?.checked ?? true
                    };
                    break;
                }
                    
                case 'sonarr': {
                    newConfig.sonarr = {
                        enabled: document.getElementById('setting-sonarr-enabled')?.checked || false,
                        host: document.getElementById('setting-sonarr-host')?.value || null,
                        port: parseInt(document.getElementById('setting-sonarr-port')?.value) || 0,
                        useSsl: document.getElementById('setting-sonarr-ssl')?.checked || false,
                        urlBase: document.getElementById('setting-sonarr-urlbase')?.value ?? '',
                        useSonarrNumbering: document.getElementById('setting-sonarr-numbering')?.checked || false,
                        autoAddSeries: document.getElementById('setting-sonarr-auto-add')?.checked ?? true,
                        searchWithoutPremium: document.getElementById('setting-sonarr-guest-search')?.checked ?? true,
                        unmonitorPremiumRequests: document.getElementById('setting-sonarr-unmonitor')?.checked ?? true,
                        qualityProfileId: Number(document.getElementById('setting-sonarr-profile')?.value || 0),
                        rootFolderPath: document.getElementById('setting-sonarr-root')?.value ?? '',
                        downloadPath: document.getElementById('setting-sonarr-download-path')?.value ?? ''
                    };
                    // GET /config returns the placeholder "[configured]" instead of the real key -
                    // only send the key if the user actually typed a new one
                    const sonarrApiKey = document.getElementById('setting-sonarr-apikey')?.value;
                    if (sonarrApiKey !== undefined && sonarrApiKey !== '[configured]') newConfig.sonarr.apiKey = sonarrApiKey;
                    break;
                }
                    
                case 'notifications':
                    const headersText = document.getElementById('setting-webhook-headers')?.value || '';
                    const webhookHeaders = {};
                    headersText.split('\n').forEach(line => {
                        const colonIdx = line.indexOf(':');
                        if (colonIdx > 0) {
                            webhookHeaders[line.substring(0, colonIdx).trim()] = line.substring(colonIdx + 1).trim();
                        }
                    });
                    newConfig.notifications = {
                        webhookUrl: document.getElementById('setting-webhook-url')?.value ?? '',
                        webhookEnabled: document.getElementById('setting-webhook-enabled')?.checked || false,
                        webhookMethod: document.getElementById('setting-webhook-method')?.value || 'POST',
                        webhookContentType: document.getElementById('setting-webhook-ct')?.value || 'application/json',
                        webhookHeaders: webhookHeaders,
                        webhookBodyTemplate: document.getElementById('setting-webhook-body')?.value || '',
                        notifyQueueFinished: document.getElementById('setting-notify-queue-finished')?.checked || false,
                        notifyDownloadFinished: document.getElementById('setting-notify-download-finished')?.checked || false,
                        notifyDownloadFailed: document.getElementById('setting-notify-download-failed')?.checked || false,
                        notifyUpdateAvailable: document.getElementById('setting-notify-update-available')?.checked || false
                    };
                    break;
                    
                case 'proxy': {
                    newConfig.proxy = {
                        enabled: document.getElementById('setting-proxy-enabled')?.checked || false,
                        allTraffic: document.getElementById('setting-proxy-all-traffic')?.checked ?? true,
                        socks: document.getElementById('setting-proxy-socks')?.checked || false,
                        host: document.getElementById('setting-proxy-host')?.value ?? '',
                        port: parseInt(document.getElementById('setting-proxy-port')?.value) || 0,
                        username: document.getElementById('setting-proxy-user')?.value ?? ''
                    };
                    // GET /config returns the placeholder "[configured]" instead of the real password -
                    // only send it if the user actually typed a new one
                    const proxyPassword = document.getElementById('setting-proxy-pass')?.value;
                    if (proxyPassword !== undefined && proxyPassword !== '[configured]') newConfig.proxy.password = proxyPassword;
                    break;
                }
                    
                case 'flaresolverr':
                    newConfig.flareSolverr = {
                        enabled: document.getElementById('setting-flare-enabled')?.checked || false,
                        host: document.getElementById('setting-flare-host')?.value || 'localhost',
                        port: parseInt(document.getElementById('setting-flare-port')?.value) || 0,
                        useSsl: document.getElementById('setting-flare-ssl')?.checked || false,
                    };
                    break;
                    
                case 'appearance': {
                    // 0 is a valid opacity/blur value - don't let || swallow it
                    const bgOpacity = parseFloat(document.getElementById('setting-bg-opacity')?.value);
                    const bgBlur = parseFloat(document.getElementById('setting-bg-blur')?.value);
                    newConfig.appearance = {
                        theme: document.getElementById('setting-theme')?.value || 'System',
                        accentColor: document.getElementById('setting-accent')?.value ?? '',
                        backgroundImagePath: document.getElementById('setting-bg-path')?.value ?? '',
                        backgroundImageOpacity: isNaN(bgOpacity) ? 0.5 : bgOpacity,
                        backgroundImageBlurRadius: isNaN(bgBlur) ? 10 : bgBlur
                    };
                    break;
                }
                    
                default:
                    showToast('Unknown settings tab', 'error');
                    return false;
            }
            
            try {
                const res = await fetch('/api/v1/config', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(newConfig)
                });
                if (res.ok) {
                    showToast('Settings saved', 'success');
                    const saved = await fetch('/api/v1/config');
                    if (saved.ok) config = await saved.json();
                    applyTheme();
                    return true;
                }
                const failure = await res.json().catch(() => ({}));
                showToast(failure.message || failure.error || 'Failed to save settings', 'error');
                return false;
            } catch (e) {
                showToast('Error saving settings', 'error');
                return false;
            }
        }

        // Reset just the current settings tab to its defaults. We load the factory
        // defaults, drop them into the in-memory config, re-render this tab, then call
        // saveSettings() - which only collects+POSTs THIS tab's fields, so the server
        // merge leaves every other tab untouched. Finally reload the real config.
        async function resetCurrentTab() {
            if (settingsTab === 'scheduler') { await schedulerRequest('settings', 'POST', { enabled: true, intervalMinutes: 15 }); await renderSchedulerSettings(); return; }
            const tabName = settingsTab;
            if (!confirm('Reset the "' + tabName + '" tab to default settings?')) return;
            clearTimeout(window._settingsSaveTimer);
            window._settingsSaveTimer = null;
            try {
                if (window._settingsSavePromise) await window._settingsSavePromise;
                const res = await fetch('/api/v1/config/defaults');
                if (!res.ok) throw new Error('HTTP ' + res.status);
                config = await res.json();
                renderSettingsTab();
                if (!await saveSettings()) throw new Error('Failed to save defaults');
                await fetchConfig();
                renderSettingsTab();
                showToast('"' + tabName + '" tab reset to default', 'success');
            } catch (e) {
                console.error('Reset tab failed:', e);
                showToast('Failed to reset tab', 'error');
            }
        }

        // Reset every setting to default. The backend preserves Crunchyroll login,
        // saved stream endpoints, and the token path so the user stays logged in.
        async function resetAllSettings() {
            if (!confirm('Reset ALL settings to default?\n\nYour Crunchyroll login is kept, but every other setting reverts. This cannot be undone.')) return;
            clearTimeout(window._settingsSaveTimer);
            window._settingsSaveTimer = null;
            try {
                if (window._settingsSavePromise) await window._settingsSavePromise;
                const res = await fetch('/api/v1/config/reset', { method: 'POST' });
                if (!res.ok) throw new Error('HTTP ' + res.status);
                await schedulerRequest('settings', 'POST', { enabled: true, intervalMinutes: 15 });
                await fetchConfig();
                renderSettingsTab();
                showToast('All settings reset to default', 'success');
            } catch (e) {
                console.error('Reset all failed:', e);
                showToast('Failed to reset settings', 'error');
            }
        }

        async function testWebhook() {
            if (!await startSettingsSave()) return;
            const url = document.getElementById('setting-webhook-url')?.value;
            if (!url) {
                showToast('Webhook URL is required', 'error');
                return;
            }
            try {
                const res = await fetch('/api/v1/config/webhook/test', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ url: url })
                });
                if (res.ok) showToast('Webhook test sent', 'success');
                else showToast('Webhook test failed', 'error');
            } catch (e) {
                showToast('Webhook test error', 'error');
            }
        }

        async function toggleSetting(key, value) {
            const settingMap = {
                'removeFinished': { section: 'general', field: 'removeFinishedDownload', label: 'Remove Finished' },
                'autoDownload': { section: 'queue', field: 'autoDownload', label: 'Auto Download' }
            };
            
            const setting = settingMap[key];
            if (!setting) {
                console.warn('Unknown toggle key:', key);
                return;
            }
            
            let updateData = {};
            updateData[setting.section] = { [setting.field]: value };
            
            try {
                const res = await fetch('/api/v1/config', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(updateData)
                });
                if (res.ok) {
                    showToast(`${setting.label} ${value ? 'enabled' : 'disabled'}`, 'success');
                    // Update local config cache
                    config[setting.section] = config[setting.section] || {};
                    config[setting.section][setting.field] = value;
                } else {
                    showToast('Failed to save setting', 'error');
                    // Revert checkbox on failure
                    const checkboxId = key === 'removeFinished' ? 'toggle-remove-finished' : 'toggle-auto-download';
                    const checkbox = document.getElementById(checkboxId);
                    if (checkbox) checkbox.checked = !value;
                }
            } catch (e) {
                showToast('Error saving setting', 'error');
                // Revert checkbox on failure
                const checkboxId = key === 'removeFinished' ? 'toggle-remove-finished' : 'toggle-auto-download';
                const checkbox = document.getElementById(checkboxId);
                if (checkbox) checkbox.checked = !value;
            }
        }

        async function toggleGlobalPause() {
            try {
                const action = isQueueGloballyPaused ? 'resume' : 'pause';
                const res = await fetch(`/api/v1/queue/${action}`, { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                isQueueGloballyPaused = !isQueueGloballyPaused;
                showToast(isQueueGloballyPaused ? 'Queue paused globally' : 'Queue resumed', 'success');
                fetchDownloads();
                fetchQueueStats();
            } catch (e) { showToast('Failed to toggle pause', 'error'); }
        }

        async function retryFailed() {
            try {
                const res = await fetch('/api/v1/queue/retry-failed', { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Retrying failed downloads', 'success');
                fetchDownloads();
            } catch (e) { showToast('Retry failed', 'error'); }
        }

        async function pauseRunning() {
            try {
                // Find all active/downloading items and pause them individually
                const activeItems = queueData.filter(i => 
                    (i.downloadProgress?.state || '').toLowerCase() === 'downloading'
                );
                if (activeItems.length === 0) {
                    showToast('No active downloads to pause', 'warning');
                    return;
                }
                for (const item of activeItems) {
                    await fetch(`/api/v1/queue/${encodeURIComponent(item.id)}/pause`, { method: 'POST' });
                }
                showToast(`Paused ${activeItems.length} download(s)`, 'success');
                fetchDownloads();
            } catch (e) { showToast('Pause failed', 'error'); }
        }

        async function clearQueue() {
            if (!confirm('Clear all items from queue?')) return;
            try {
                const res = await fetch('/api/v1/queue', { method: 'DELETE' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Queue cleared', 'success');
                fetchDownloads();
            } catch (e) { showToast('Clear failed', 'error'); }
        }

        async function retryDownload(id) {
            try {
                const res = await fetch(`/api/v1/queue/${encodeURIComponent(id)}/retry`, { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Retrying download', 'success');
                fetchDownloads();
            } catch (e) { showToast('Retry failed', 'error'); }
        }

        async function startDownload(id) {
            try {
                const res = await fetch(`/api/v1/queue/${encodeURIComponent(id)}/start`, { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Starting download', 'success');
                fetchDownloads();
            } catch (e) { showToast('Start failed', 'error'); }
        }

        async function togglePauseResume(id, isDownloading) {
            try {
                const endpoint = isDownloading ? 'pause' : 'resume';
                const res = await fetch(`/api/v1/queue/${encodeURIComponent(id)}/${endpoint}`, { method: 'POST' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                fetchDownloads();
            } catch (e) { showToast('Action failed', 'error'); }
        }

        async function removeFromQueue(id) {
            if (!confirm('Remove this item from queue?')) return;
            try {
                const res = await fetch(`/api/v1/queue/${encodeURIComponent(id)}`, { method: 'DELETE' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Removed from queue', 'success');
                if (currentPage === 'downloads') fetchDownloads();
            } catch (e) { showToast('Remove failed', 'error'); }
        }

        async function deleteDownloadedFile(id) {
            if (!confirm('Delete the downloaded file from the server?\n\nThis permanently deletes the file on the host running Cruncharr.')) return;
            try {
                const res = await fetch(`/api/v1/queue/${encodeURIComponent(id)}/file`, { method: 'DELETE' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                showToast('Downloaded file deleted', 'success');
                if (currentPage === 'downloads') fetchDownloads();
            } catch (e) { showToast('Delete failed', 'error'); }
        }

        function getFilteredHistoryData() {
            return historyFilterText
                ? historyData.filter(item =>
                    (item.seriesTitle || '').toLowerCase().includes(historyFilterText) ||
                    (item.seriesDescription || '').toLowerCase().includes(historyFilterText) ||
                    (item.sonarrSlugTitle || '').toLowerCase().includes(historyFilterText)
                  )
                : historyData;
        }

        async function refreshHistory() {
            const filtered = getFilteredHistoryData();
            if (!filtered.length) {
                showToast('No filtered series to refresh', 'info');
                return;
            }

            showToast(`Refreshing ${filtered.length} filtered series...`, 'info');
            let refreshed = 0;
            for (const series of filtered) {
                if (!series.seriesId) continue;
                try {
                    const res = await fetch(`/api/v1/history/update-series/${encodeURIComponent(series.seriesId)}`, { method: 'POST' });
                    if (res.ok) refreshed++;
                } catch (e) { /* continue refreshing the remaining filtered series */ }
            }
            await fetchHistoryData();
            showToast(`Refreshed ${refreshed} of ${filtered.length} filtered series`, refreshed === filtered.length ? 'success' : 'warning');
            // Restart history auto-refresh interval if it was cleared
            if (!historyIntervalId) {
                historyIntervalId = setInterval(() => {
                    if (currentPage === 'history') fetchHistoryData();
                }, HISTORY_POLL_INTERVAL_MS);
            }
        }
        async function addMissingToQueue() {
            if (!confirm('This will add all missing episodes across all series to the queue. Continue?')) return;
            try {
                // Fetch rich history to find series with missing episodes
                const res = await fetch('/api/v1/history/rich?forceRefresh=true');
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const data = await res.json();
                if ((data || []).some(series => series.sonarrStatusUnavailable)) {
                    showToast('Sonarr status is unavailable. Retry after the connection recovers.', 'error');
                    return;
                }
                let added = 0;
                
                // Iterate through history and add missing episodes
                for (const series of (data || [])) {
                    for (const season of (series.seasons || [])) {
                        for (const episode of (season.episodes || [])) {
                            if (!episodeHasCompletedArtifact(episode) && episode.episodeId) {
                                if (episode.isEpisodeAvailableOnStreamingService === false) continue;
                                const queueRes = await sendDownloadRequest({
                                    method: 'POST',
                                    headers: { 'Content-Type': 'application/json' },
                                    body: JSON.stringify({
                                        episodeId: episode.episodeId,
                                        ...historyQueueOverrides(episode.episodeId, [series]),
                                        title: episode.episodeTitle || 'Unknown',
                                        seriesTitle: series.seriesTitle || 'Unknown',
                                        seasonNumber: season.seasonNum || 1,
                                        ...queueEpisodeIdentity(episode.episode),
                                        thumbnailUrl: episode.thumbnailImageUrl || ''
                                    })
                                });
                                if ((await readQueueAdmission(queueRes)).added) added++;
                            }
                        }
                    }
                }
                
                if (added > 0) {
                    showToast(`Submitted ${added} missing episode request(s)`, 'success');
                } else {
                    showToast('No missing episodes found', 'info');
                }
            } catch (e) {
                showToast('Failed to add missing episodes', 'error');
            }
        }
        
        function filterHistory(query) {
            historyFilterText = query.toLowerCase();
            renderHistoryContent();
        }
        
        async function refreshSeries(id) {
            try {
                const res = await fetch(`/api/v1/history/update-series/${encodeURIComponent(id)}`, { method: 'POST' });
                if (res.ok) {
                    showToast('Series refreshed', 'success');
                    await fetchHistoryData(true);
                    if (document.getElementById('modal')?.classList.contains('active') && document.getElementById('modal-title')?.textContent === historyData.find(series => series.seriesId === id)?.seriesTitle) {
                        await showHistorySeriesDetail(id);
                    }
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Failed to refresh series', 'error');
                }
            } catch (e) {
                showToast('Failed to refresh series', 'error');
            }
        }

        function attachDropdownListener(dropdownId, dropdownEl) {
            // Remove any existing listener for this dropdown
            const existingListener = ACTIVE_DROPDOWN_LISTENERS.get(dropdownId);
            if (existingListener) {
                document.removeEventListener('click', existingListener);
                ACTIVE_DROPDOWN_LISTENERS.delete(dropdownId);
            }
            const listener = function closeDropdown(e) {
                if (!dropdownEl.contains(e.target)) {
                    dropdownEl.remove();
                    document.removeEventListener('click', listener);
                    ACTIVE_DROPDOWN_LISTENERS.delete(dropdownId);
                }
            };
            ACTIVE_DROPDOWN_LISTENERS.set(dropdownId, listener);
            setTimeout(() => {
                document.addEventListener('click', listener);
            }, 0);
        }

        function removeDropdown(dropdownId) {
            const dropdown = document.getElementById(dropdownId);
            if (dropdown) {
                dropdown.remove();
                const listener = ACTIVE_DROPDOWN_LISTENERS.get(dropdownId);
                if (listener) {
                    document.removeEventListener('click', listener);
                    ACTIVE_DROPDOWN_LISTENERS.delete(dropdownId);
                }
            }
        }

        // Opens a menu under the clicked button and keeps it on screen. Clicking again closes it.
        // `items` are { icon, label, action }.
        function toggleDropdown(id, event, items) {
            if (document.getElementById(id)) { removeDropdown(id); return; }
            const dropdown = document.createElement('div');
            dropdown.id = id;
            dropdown.className = 'dropdown-menu active';
            for (const item of items) {
                const button = document.createElement('button');
                button.type = 'button';
                button.className = 'dropdown-item';
                button.innerHTML = `${icon(item.icon)} ${item.label}`;
                button.addEventListener('click', () => { removeDropdown(id); item.action(); });
                dropdown.appendChild(button);
            }
            document.body.appendChild(dropdown);

            const anchor = event.target.closest('button').getBoundingClientRect();
            const left = Math.min(anchor.left, window.innerWidth - dropdown.offsetWidth - 8);
            dropdown.style.top = `${anchor.bottom + 6}px`;
            dropdown.style.left = `${Math.max(8, left)}px`;
            document.getElementById('content')?.addEventListener('scroll', () => removeDropdown(id), { once: true });
            attachDropdownListener(id, dropdown);
        }

        function showHistoryMaintenanceMenu(event) {
            toggleDropdown('maintenance-dropdown', event, [
                { icon: 'refresh', label: 'Refresh all series', action: refreshAllSeries },
                { icon: 'sort', label: 'Sort saved history', action: sortHistory },
                { icon: 'trash', label: 'Remove unavailable episodes', action: cleanupUnavailableEpisodes }
            ]);
        }

        async function cleanupUnavailableEpisodes() {
            if (!confirm('Remove unavailable episodes from history?')) return;
            try {
                showToast('Cleaning up unavailable episodes...', 'info');
                const res = await fetch('/api/v1/history/cleanup', { method: 'POST' });
                if (res.ok) {
                    showToast('Cleanup completed', 'success');
                    fetchHistoryData();
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Cleanup failed', 'error');
                }
            } catch (e) {
                showToast('Cleanup failed', 'error');
            }
        }

        async function sortHistory() {
            try {
                showToast('Sorting history...', 'info');
                const res = await fetch('/api/v1/history/sort', { method: 'POST' });
                if (res.ok) {
                    showToast('History sorted', 'success');
                    historySortField = '';
                    fetchHistoryData();
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Sort failed', 'error');
                }
            } catch (e) {
                showToast('Sort failed', 'error');
            }
        }

        async function refreshAllSeries() {
            if (!historyData || historyData.length === 0) {
                showToast('No series to refresh', 'warning');
                return;
            }
            showToast('Refreshing all series...', 'info');
            let refreshed = 0;
            for (const series of historyData) {
                if (series.seriesId) {
                    try {
                        const res = await fetch(`/api/v1/history/update-series/${encodeURIComponent(series.seriesId)}`, { method: 'POST' });
                        if (res.ok) refreshed++;
                    } catch (e) {
                        console.error('Failed to refresh series:', series.seriesId);
                    }
                }
            }
            showToast(`Refreshed ${refreshed} series`, 'success');
            fetchHistoryData();
        }

        function toggleSortMenu(event) {
            toggleDropdown('sort-dropdown', event, [
                { icon: 'sort', label: 'Title, A to Z', action: () => sortHistoryBy('title') },
                { icon: 'download', label: 'Missing episodes first', action: () => sortHistoryBy('status') }
            ]);
        }

        // Applied to every refresh as well, so polling does not undo the order the user picked.
        function sortedHistory(series) {
            if (historySortField === 'title') {
                return [...series].sort((a, b) => (a.seriesTitle || '').localeCompare(b.seriesTitle || ''));
            }
            if (historySortField === 'status') {
                const completeness = item => {
                    const have = seriesHaveCount(item), total = seriesTotalCount(item);
                    if (total > 0 && have >= total) return 2;
                    return have > 0 ? 1 : 0;
                };
                return [...series].sort((a, b) => completeness(a) - completeness(b));
            }
            return series;
        }

        function sortHistoryBy(field) {
            historySortField = field;
            historyData = sortedHistory(historyData);
            renderHistoryContent();
            showToast(`Sorted by ${field}`, 'success');
        }
        
        // ================== HISTORY DETAIL & PARTIAL DOWNLOAD ==================
        
        // History keeps Crunchyroll's audio-description hint as a trailing "*" ("en-US*" = the English
        // dub, which also offers an audio-description option). It is the same dub, so show and
        // compare plain language codes.
        function plainDubLanguages(languages) {
            return [...new Set((languages || []).map(code => String(code).replace(/\*$/, '')))];
        }

        function isEpisodePartiallyDownloaded(episode) {
            // Upstream parity: partial download tracking can be disabled in History settings
            if (config?.history?.checkPartialDownloads === false) return false;
            const downloadedDubs = plainDubLanguages(episode.downloadedDubLang);
            const downloadedSubs = episode.downloadedSoftSubs || [];
            const availableDubs = plainDubLanguages(episode.availableDubLang);
            const availableSubs = episode.availableSoftSubs || [];
            const requestedDubs = episode.requestedDubLang || config?.download?.dubLanguages || [];
            const requestedSubs = episode.requestedSoftSubs || config?.download?.softSubs || [];

            const hasSomeDownloads = downloadedDubs.length > 0 || downloadedSubs.length > 0;
            if (!hasSomeDownloads) return false;

            // Only count a requested language as missing when it is actually available for this
            // episode — orange should not appear for languages Crunchyroll never offered.
            const missingDubs = requestedDubs.filter(d => availableDubs.includes(d) && !downloadedDubs.includes(d));
            const missingSubs = requestedSubs.filter(s => availableSubs.includes(s) && !downloadedSubs.includes(s));

            return missingDubs.length > 0 || missingSubs.length > 0;
        }
        
        // Historical WasDownloaded means a download completed once; the artifact can later be
        // deleted or moved. The API verifies Cruncharr's recorded path and Sonarr's live HasFile.
        function episodeHasCompletedArtifact(episode) {
            if (typeof episode?.hasCompletedArtifact === 'boolean') return episode.hasCompletedArtifact;
            return !!(episode?.wasDownloaded || episode?.sonarrHasFile);
        }

        // An episode counts as "have" only while a verified Cruncharr/Sonarr artifact exists.
        function episodeIsHave(episode, series) {
            const hasLocal = typeof episode?.hasLocalArtifact === 'boolean'
                ? episode.hasLocalArtifact
                : !!episode?.wasDownloaded;
            const countSonarr = config?.history?.countSonarr !== false;
            return hasLocal || !!(countSonarr && episode?.sonarrHasFile);
        }

        // "Have" / total counts for a series, factoring Sonarr-owned files (see episodeIsHave).
        function seriesHaveCount(series) {
            return (series.seasons || []).reduce((n, se) => n + (se.episodes || []).filter(e => episodeIsHave(e, series)).length, 0);
        }
        function seriesTotalCount(series) {
            return (series.seasons || []).reduce((n, se) => n + (se.episodes || []).length, 0) || series.totalEpisodes || 0;
        }

        function getEpisodeDownloadStatus(episode, series) {
            const countsAsHave = episodeIsHave(episode, series);
            if (countsAsHave && episode.wasDownloaded && isEpisodePartiallyDownloaded(episode)) {
                return { class: 'status-partial', icon: icon('check') };
            }
            if (countsAsHave) {
                return { class: 'status-full', icon: icon('check') };
            }
            return { class: 'status-none', icon: '' };
        }
        
        function getEpisodeStatusTooltip(episode, series) {
            if (series?.sonarrStatusUnavailable && !episode.hasLocalArtifact) return 'Sonarr file status is temporarily unavailable';
            if (!episodeHasCompletedArtifact(episode)) {
                return episode.wasDownloaded
                    ? 'Previously downloaded, but the completed file is missing — available to re-download'
                    : 'Not downloaded';
            }
            const downloadedDubs = plainDubLanguages(episode.downloadedDubLang);
            const downloadedSubs = episode.downloadedSoftSubs || [];
            const availableDubs = plainDubLanguages(episode.availableDubLang);
            const availableSubs = episode.availableSoftSubs || [];
            const requestedDubs = episode.requestedDubLang || config?.download?.dubLanguages || [];
            const requestedSubs = episode.requestedSoftSubs || config?.download?.softSubs || [];

            let tooltip = '';
            if (downloadedDubs.length > 0) {
                tooltip += `Downloaded dubs: ${downloadedDubs.join(', ')}\n`;
            }
            if (downloadedSubs.length > 0) {
                tooltip += `Downloaded subs: ${downloadedSubs.join(', ')}\n`;
            }
            if (availableSubs.length > 0) {
                tooltip += `Available subs: ${availableSubs.join(', ')}\n`;
            }

            // Only surface languages that are actually available for this episode.
            const missingDubs = requestedDubs.filter(d => availableDubs.includes(d) && !downloadedDubs.includes(d));
            const missingSubs = requestedSubs.filter(s => availableSubs.includes(s) && !downloadedSubs.includes(s));
            const missing = [...missingDubs, ...missingSubs];

            if (missing.length > 0) {
                tooltip += `Available but missing: ${missing.join(', ')}`;
            }

            const tip = tooltip.trim();
            if (tip) return tip;
            if (episode.sonarrHasFile) {
                return 'File present in Sonarr (re-download suppressed)';
            }
            return 'Not downloaded';
        }
        
        async function showHistorySeriesDetail(seriesId) {
            const series = historyData.find(s => s.seriesId === seriesId);
            if (!series) return;
            
            const modalTitle = document.getElementById('modal-title');
            const modalBody = document.getElementById('modal-body');
            const modalFooter = document.getElementById('modal-footer');
            const modalEl = document.getElementById('modal');
            if (modalTitle) modalTitle.textContent = series.seriesTitle || 'Series Details';
            if (modalBody) modalBody.innerHTML = '<div class="loading"><div class="spinner"></div>Loading episodes...</div>';
            if (modalFooter) modalFooter.innerHTML = `
                <button class="header-btn desktop-only" onclick="closeModal()">Close</button>
                <button class="header-btn" onclick="refreshSeries('${escapeJsString(seriesId)}')">${icon('refresh')} Refresh</button>
                <button class="header-btn" onclick="showSeriesSettingsOverride('${escapeJsString(seriesId)}')">${icon('sliders')} Settings</button>
                ${series.sonarrSeriesId ? `<button class="header-btn" onclick="matchEpisodesForSeries('${escapeJsString(seriesId)}'); closeModal();">${icon('link')} Match episodes</button>` : ''}
                <button class="header-btn danger" onclick="removeSeriesFromHistory('${escapeJsString(seriesId)}', '${escapeJsString(series.seriesTitle || '')}')">${icon('trash')} Remove from history</button>
            `;
            if (modalEl) modalEl.classList.add('active');

            const request = historyDetailGate.begin();
            renderHistorySeriesDetailContent(series);
            try {
                const res = await fetch(`/api/v1/history/series/${encodeURIComponent(seriesId)}`, { signal: request.signal });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const fresh = await res.json();
                if (!historyDetailGate.isCurrent(request) || !modalEl?.classList.contains('active') || modalTitle?.textContent !== series.seriesTitle) return;
                historyData = historyData.map(item => item.seriesId === seriesId ? fresh : item);
                historyRichData = historyData;
                if (JSON.stringify(series) !== JSON.stringify(fresh)) {
                    renderHistorySeriesDetailContent(fresh);
                    renderHistoryContent();
                    updateHistoryStatus();
                }
            } catch (e) {
                if (!historyDetailGate.isCurrent(request) || e.name === 'AbortError') return;
                showToast('Could not refresh episode status. Showing the last loaded history.', 'warning');
            }
        }

        async function removeSeriesFromHistory(seriesId, seriesTitle) {
            if (!confirm(`Remove "${seriesTitle || 'this series'}" from history?\n\nThis only removes it from Cruncharr's history list — your downloaded files are NOT deleted.`)) return;
            try {
                const res = await fetch(`/api/v1/history/series/${encodeURIComponent(seriesId)}`, { method: 'DELETE' });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                if (typeof showToast === 'function') showToast('Removed from history', 'success');
                closeModal();
                if (window._seriesPopulated) delete window._seriesPopulated[seriesId];
                await fetchHistoryData();
            } catch (e) {
                if (typeof showToast === 'function') showToast('Failed to remove from history', 'error');
            }
        }

        function renderHistorySeriesDetailContent(series) {
            const body = document.getElementById('modal-body');
            if (!body) return;
            const requestedDubs = config?.download?.dubLanguages || ['ja-JP'];
            const requestedSubs = config?.download?.softSubs || ['en-US'];
            
            let html = `
                <div class="history-detail-header">
                    <div class="history-detail-poster">${artwork(series.thumbnailImageUrl)}</div>
                    <div class="history-detail-info">
                        <div class="history-detail-stats" role="status">
                            <span>${historyProgressText(series)}</span>
                            ${series.hasNewEpisodes ? '<span class="badge badge-new">New</span>' : ''}
                        </div>
                        <div class="history-detail-meta">${escapeHtml(series.seriesDescription || '')}</div>
                        <button class="header-btn" data-schedule-series="${escapeHtmlAttribute(series.seriesId)}" onclick="toggleSeriesSchedule(this)">Schedule new episodes</button>
                    </div>
                </div>
            `;
            
            // Render seasons
            const seasons = series.seasons || [];
            if (seasons.length === 0) {
                html += emptyState('info', 'No seasons found');
                body.innerHTML = html;
                return;
            }
            
            html += seasons.map(season => {
                const seasonEpisodes = season.episodes || [];
                const regularEpisodes = seasonEpisodes.filter(ep => !ep.specialEpisode);
                const specialEpisodes = seasonEpisodes.filter(ep => ep.specialEpisode);
                const availability = (episodes, noun) => `${episodes.filter(ep => episodeIsHave(ep, series)).length} of ${countLabel(episodes.length, noun)}`;
                const seasonAvailability = [
                    regularEpisodes.length || !specialEpisodes.length ? availability(regularEpisodes, 'episode') : '',
                    specialEpisodes.length ? availability(specialEpisodes, 'special') : ''
                ].filter(Boolean).join(' · ');
                const episodesHtml = seasonEpisodes.map(ep => {
                    const status = getEpisodeDownloadStatus(ep, series);
                    const tooltip = getEpisodeStatusTooltip(ep, series);
                    const airDate = ep.episodeCrPremiumAirDate ? new Date(ep.episodeCrPremiumAirDate) : null;
                    const airStr = airDate && !isNaN(airDate.getTime()) ? airDate.toLocaleDateString() : '';
                    const providerEpisodeLabel = ep.episode || '?';
                    const episodeIdentityLabel = ep.specialEpisode && ep.sonarrSeasonEpisodeText
                        ? `${ep.sonarrSeasonEpisodeText} · CR ${providerEpisodeLabel}`
                        : providerEpisodeLabel;
                    const sonarrTip = series.sonarrStatusUnavailable ? 'Sonarr status unavailable'
                        : (ep.sonarrHasFile ? 'File in Sonarr' : ep.sonarrIsMonitored ? 'Monitored in Sonarr, no file yet' : 'In Sonarr, not monitored')
                            + (ep.sonarrSeasonEpisodeText ? ` (${ep.sonarrSeasonEpisodeText})` : '');
                    const sonarrLabel = ep.sonarrEpisodeId
                        ? sonarrBadge('Sonarr', sonarrTip, ep.sonarrHasFile && !series.sonarrStatusUnavailable)
                        : '';
                    const args = [series.seriesTitle, ep.episodeTitle, ep.thumbnailImageUrl].map(value => `'${escapeJsString(value || '')}'`).join(', ');
                    const canDownload = !episodeHasCompletedArtifact(ep) && !series.sonarrStatusUnavailable;

                    return `
                        <div class="history-episode">
                            <div class="history-episode-number">${escapeHtml(episodeIdentityLabel)}</div>
                            <div class="history-episode-title">${escapeHtml(ep.episodeTitle || 'Unknown Episode')}${airStr ? `<span class="history-episode-airdate"> · ${escapeHtml(airStr)}</span>` : ''}</div>
                            <div class="history-episode-langs">
                                ${sonarrLabel}
                                ${plainDubLanguages(ep.downloadedDubLang).map(d => `<span class="lang-badge">${escapeHtml(d)}</span>`).join('')}
                            </div>
                            <div class="tooltip-container" tabindex="0" aria-label="${escapeHtmlAttribute(tooltip)}">
                                <div class="status-icon ${status.class}">${status.icon}</div>
                                <div class="tooltip-text">${escapeHtml(tooltip).replace(/\n/g, '<br>')}</div>
                            </div>
                            <div class="history-episode-actions">
                                ${canDownload ? `
                                    <button class="btn-icon" onclick="toggleEpisodeOptions(event, '${escapeJsString(series.seriesId)}', '${escapeJsString(season.seasonId)}', '${escapeJsString(ep.episodeId)}', ${args})" title="Choose dubs and subtitles" aria-label="Choose dubs and subtitles">${icon('sliders')}</button>
                                    <button class="btn-icon" onclick="addHistoryEpisodeToQueue('${escapeJsString(ep.episodeId)}', ${args})" title="Add to queue with the default dubs and subtitles" aria-label="Add to queue">${icon('download')}</button>` : ''}
                            </div>
                        </div>
                    `;
                }).join('');
                
                return `
                    <div class="history-season">
                        <div class="history-season-header" onclick="this.parentElement.classList.toggle('open')">
                            <span class="season-chevron">${icon('chevronRight')}</span>
                            <span class="history-season-title">${escapeHtml(season.seasonTitle || `Season ${season.seasonNum || 1}`)}</span>
                            <span class="hint">${seasonAvailability}</span>
                            <div class="history-season-actions">
                                <button class="btn-icon" onclick="event.stopPropagation(); showSeasonSettingsOverride('${escapeJsString(season.seasonId)}')" title="Season settings" aria-label="Season settings">${icon('sliders')}</button>
                                <button class="btn-icon" onclick="event.stopPropagation(); downloadSeason('${escapeJsString(series.seriesId)}', '${escapeJsString(season.seasonId)}')" title="Download whole season" aria-label="Download whole season">${icon('download')}</button>
                            </div>
                        </div>
                        <div class="history-season-body">
                            ${episodesHtml}
                        </div>
                    </div>
                `;
            }).join('');
            
            body.innerHTML = html;
            updateScheduleButtons();
        }
        
        async function addHistoryEpisodeToQueue(episodeId, seriesTitle, episodeTitle, thumbnailUrl = '') {
            try {
                const payload = {
                    episodeId: episodeId,
                    ...historyQueueOverrides(episodeId),
                    title: episodeTitle || 'Unknown Episode',
                    seriesTitle: seriesTitle || 'Unknown'
                };
                if (thumbnailUrl) payload.thumbnailUrl = thumbnailUrl;
                const res = await sendDownloadRequest({
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(payload)
                });
                const admission = await readQueueAdmission(res);
                showToast(admission.data?.message || (admission.added ? 'Added to queue' : 'Episode is already in the queue'), admission.added ? 'success' : 'info');
            } catch (e) {
                showToast(e.message || 'Failed to submit download request', 'error');
            }
        }

        // Inline per-episode dub/sub picker (expands under the episode row; no modal -> no z-index risk).
        async function toggleEpisodeOptions(ev, seriesId, seasonId, episodeId, seriesTitle, episodeTitle, thumbnailUrl = '') {
            const row = ev.target.closest('.history-episode');
            if (!row) return;
            const existing = row.nextElementSibling;
            if (existing && existing.classList.contains('episode-options-panel')) { existing.remove(); return; }
            const panel = document.createElement('div');
            panel.className = 'episode-options-panel';
            panel.innerHTML = '<div class="loading"><div class="spinner"></div>Loading options…</div>';
            row.after(panel);
            try {
                const res = await fetch(`/api/v1/history/episode-with-dubs/${encodeURIComponent(seriesId)}/${encodeURIComponent(seasonId)}/${encodeURIComponent(episodeId)}`);
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const d = await res.json();
                const episode = d.episode || d.Episode || {};
                const dubs = plainDubLanguages(episode.historyEpisodeAvailableDubLang || episode.HistoryEpisodeAvailableDubLang || episode.availableDubLang || episode.AvailableDubLang);
                const subs = episode.historyEpisodeAvailableSoftSubs || episode.HistoryEpisodeAvailableSoftSubs || episode.availableSoftSubs || episode.AvailableSoftSubs || [];
                const overrideDubs = d.dubList || d.DubList || [];
                const overrideSubs = d.subList || d.SubList || [];
                const defDubs = overrideDubs.length ? overrideDubs : (config?.download?.dubLanguages || ['ja-JP']);
                const defSubs = overrideSubs.length ? overrideSubs : (config?.download?.softSubs || ['en-US']);
                const choices = (label, languages, selected, name) => `
                    <div class="option-group">
                        <strong>${label}</strong>
                        ${languages.map(language => `<label class="checkbox-label"><input type="checkbox" data-${name}="${escapeHtmlAttribute(language)}" ${selected.includes(language) ? 'checked' : ''}> ${escapeHtml(languageName(language))}</label>`).join('')
                            || '<span class="hint">None available</span>'}
                    </div>`;
                panel.innerHTML = `
                    ${choices('Dubs', dubs, defDubs, 'dub')}
                    ${choices('Subtitles', subs, defSubs, 'sub')}
                    <button class="header-btn" onclick="downloadEpisodeWithOptions(this, '${escapeJsString(episodeId)}', '${escapeJsString(seriesTitle)}', '${escapeJsString(episodeTitle)}', '${escapeJsString(thumbnailUrl)}')">${icon('download')} Download selected</button>
                `;
            } catch (e) {
                panel.innerHTML = '<span class="text-error">Failed to load options for this episode</span>';
            }
        }

        async function downloadEpisodeWithOptions(btn, episodeId, seriesTitle, episodeTitle, thumbnailUrl = '') {
            const panel = btn.closest('.episode-options-panel');
            if (!panel) return;
            const dubs = [...panel.querySelectorAll('input[data-dub]:checked')].map(i => i.getAttribute('data-dub'));
            const subs = [...panel.querySelectorAll('input[data-sub]:checked')].map(i => i.getAttribute('data-sub'));
            btn.disabled = true;
            try {
                const payload = {
                    episodeId: episodeId,
                    ...historyQueueOverrides(episodeId),
                    title: episodeTitle || 'Unknown Episode',
                    seriesTitle: seriesTitle || 'Unknown',
                    selectedDubs: dubs.length ? dubs : null,
                    selectedSubs: subs.length ? subs : null
                };
                if (thumbnailUrl) payload.thumbnailUrl = thumbnailUrl;
                const res = await sendDownloadRequest({
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(payload)
                });
                const admission = await readQueueAdmission(res);
                showToast(admission.data?.message || (admission.added ? 'Added to queue with selected dubs/subs' : 'Episode is already in the queue'), admission.added ? 'success' : 'info');
                panel.remove();
                checkLanguageSuggestion();
            } catch (e) {
                btn.disabled = false;
                showToast(e.message || 'Failed to submit download request', 'error');
            }
        }
        
        async function downloadSeason(seriesId, seasonId) {
            if (!confirm(downloadActionLabel() + ': request all episodes in this season?')) return;
            try {
                const res = await fetch(`/api/v1/series/${encodeURIComponent(seriesId)}/episodes`);
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const episodes = await res.json();
                let added = 0;
                
                for (const ep of (episodes || [])) {
                    if (ep.seasonId === seasonId || ep.seasonNumber === parseInt(seasonId)) {
                        const queueRes = await sendDownloadRequest({
                            method: 'POST',
                            headers: { 'Content-Type': 'application/json' },
                            body: JSON.stringify({
                                episodeId: ep.id,
                                ...historyQueueOverrides(ep.id),
                                title: ep.title || 'Unknown',
                                seriesTitle: ep.seriesTitle || 'Unknown',
                                seasonNumber: ep.seasonNumber || 1,
                                ...queueEpisodeIdentity(ep.episode ?? ep.episodeNumber),
                                thumbnailUrl: ep.thumbnailUrl || null,
                                coverArtUrl: ep.coverArtUrl || null,
                                description: ep.description || null
                            })
                        });
                        if ((await readQueueAdmission(queueRes)).added) added++;
                    }
                }
                
                showToast(added ? `Submitted ${added} episode request(s)` : 'Selected episodes are already available or queued.', added ? 'success' : 'info');
            } catch (e) {
                showToast('Failed to queue season', 'error');
            }
        }
        
        // ================== HISTORY SEARCH POPUP ==================
        
        function openHistorySearchPopup() {
            historySearchPopupOpen = true;
            const popup = document.getElementById('history-search-popup');
            const input = document.getElementById('history-search-input');
            if (popup && input) {
                popup.style.display = 'block';
                input.focus();
                updateHistorySearchPopup(input.value);
            }
            
            // Close popup when clicking outside
            const existingListener = document._historySearchClickListener;
            if (existingListener) {
                document.removeEventListener('click', existingListener);
            }
            document._historySearchClickListener = closeHistorySearchOnClickOutside;
            setTimeout(() => {
                document.addEventListener('click', document._historySearchClickListener);
            }, 0);
        }
        
        function closeHistorySearchPopup() {
            const popup = document.getElementById('history-search-popup');
            if (popup) popup.style.display = 'none';
            historySearchPopupOpen = false;
            if (document._historySearchClickListener) {
                document.removeEventListener('click', document._historySearchClickListener);
                document._historySearchClickListener = null;
            }
            // Update orange dot indicator without full re-render
            if (currentPage === 'history') {
                const input = document.getElementById('history-search-input');
                if (input) {
                    const existingDot = input.parentElement?.querySelector('.search-active-dot');
                    if (historySearchQuery && !existingDot) {
                        const dot = document.createElement('div');
                        dot.className = 'search-active-dot';
                        input.parentElement?.appendChild(dot);
                    } else if (!historySearchQuery && existingDot) {
                        existingDot.remove();
                    }
                }
            }
        }
        
        function closeHistorySearchOnClickOutside(e) {
            const popup = document.getElementById('history-search-popup');
            const input = document.getElementById('history-search-input');
            if (popup && !popup.contains(e.target) && !input?.contains(e.target) && !input?.parentElement?.contains(e.target)) {
                closeHistorySearchPopup();
            }
        }
        
        let historySearchDebounce;
        function onHistorySearchInput(value) {
            historySearchQuery = value;
            clearTimeout(historySearchDebounce);
            historySearchDebounce = setTimeout(() => {
                filterHistory(value);
                updateHistorySearchPopup(value);
            }, HISTORY_SEARCH_DEBOUNCE_MS);
        }
        
        function updateHistorySearchPopup(query) {
            const popup = document.getElementById('history-search-popup');
            if (!popup) return;
            
            const filtered = query 
                ? historyData.filter(item => 
                    (item.seriesTitle || '').toLowerCase().includes(query.toLowerCase()) ||
                    (item.seriesDescription || '').toLowerCase().includes(query.toLowerCase()) ||
                    (item.sonarrSlugTitle || '').toLowerCase().includes(query.toLowerCase())
                  )
                : historyData;
            
            if (filtered.length === 0) {
                popup.innerHTML = '<div class="popup-note">No matching series</div>';
                return;
            }
            
            popup.innerHTML = filtered.slice(0, 10).map(item => `
                <div class="search-result-item" onclick="showHistorySeriesDetail('${escapeJsString(item.seriesId)}'); closeHistorySearchPopup();">
                    <div class="search-result-info">
                        <div class="search-result-title">${escapeHtml(item.seriesTitle || 'Unknown')}</div>
                        <div class="search-result-desc">${escapeHtml(item.seriesDescription || '')}</div>
                    </div>
                </div>
            `).join('');
        }

        async function maybeRefreshHistoryCoverArt() {
            if (window._historyCoverRefreshAttempted) return;
            // v5 removes the legacy episode-thumbnail fallback from the series-poster field. Re-run
            // once for browsers that completed v4 while a screenshot was still persisted there.
            const migrationKey = 'cruncharr-history-series-posters-v5';
            if (readLocalStorage(migrationKey) === 'complete') return;

            // Legacy rows may contain a download-time episode still instead of a series poster.
            // URL equality cannot reliably identify those rows because Crunchyroll rotates image
            // variants. Refresh every existing series once so the backend reapplies poster_tall.
            const candidates = historyData.filter(series => !!series?.seriesId);
            if (!candidates.length) return;

            window._historyCoverRefreshAttempted = true;
            let refreshed = false;
            let completed = true;
            for (const series of candidates) {
                try {
                    const res = await fetch(`/api/v1/history/update-series/${encodeURIComponent(series.seriesId)}`, { method: 'POST' });
                    const result = res.ok ? await res.json() : null;
                    const succeeded = res.ok && result?.success === true;
                    refreshed = succeeded || refreshed;
                    completed = succeeded && completed;
                } catch (e) {
                    completed = false;
                }
            }
            if (completed) {
                writeLocalStorage(migrationKey, 'complete');
            }
            if (refreshed && currentPage === 'history') await fetchHistoryData();
        }
        
        // ================== SONARR MENU ==================
        
        function openSonarrMenu(event) {
            toggleDropdown('sonarr-dropdown', event, [
                { icon: 'link', label: 'Match all series', action: matchAllSeriesSonarr },
                { icon: 'refresh', label: 'Refresh Sonarr status', action: () => fetchHistoryData(true) }
            ]);
        }

        // One-shot-per-session background match so Sonarr data appears on the History page
        // automatically (the manual "Match all series" menu item still works for re-runs).
        async function maybeAutoMatchSonarr() {
            if (window._sonarrAutoMatched) return;
            if (!config?.sonarr?.enabled) return;
            if (!Array.isArray(historyData) || !historyData.some(s => s && !s.sonarrSeriesId)) return;
            window._sonarrAutoMatched = true; // set first so polling never re-triggers or loops
            try {
                const res = await fetch('/api/v1/history/sonarr/match-series', { method: 'POST' });
                if (res.ok) {
                    const data = await res.json().catch(() => ({}));
                    if (data && data.matched > 0) fetchHistoryData();
                }
            } catch (e) { /* silent; manual "Match all series" remains available */ }
        }

        async function matchAllSeriesSonarr() {
            try {
                showToast('Matching all series with Sonarr...', 'info');
                const res = await fetch('/api/v1/history/sonarr/match-series', { method: 'POST' });
                if (res.ok) {
                    const data = await res.json().catch(() => ({}));
                    const noSonarr = data.sonarrSeriesCount === 0;
                    showToast(data.message || 'Sonarr match completed', noSonarr ? 'error' : 'success');
                    fetchHistoryData();
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Sonarr match failed', 'error');
                }
            } catch (e) {
                showToast('Sonarr match failed', 'error');
            }
        }
        
        async function matchEpisodesForSeries(seriesId) {
            try {
                showToast('Matching episodes with Sonarr...', 'info');
                const res = await fetch(`/api/v1/history/sonarr/match-episodes/${encodeURIComponent(seriesId)}?rematchAll=true`, { method: 'POST' });
                if (res.ok) {
                    showToast('Episodes matched successfully', 'success');
                    fetchHistoryData(true);
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Episode match failed', 'error');
                }
            } catch (e) {
                showToast('Episode match failed', 'error');
            }
        }
        
        // Live-gate the Sonarr-dependent settings on the Enabled toggle so a checkbox never
        // sits there doing nothing. Called on render and whenever Enabled is flipped.
        async function loadSonarrRequestSettings() {
            const status = document.getElementById('sonarr-request-status');
            if (!status) return;
            try {
                const [optionResponse, requestResponse] = await Promise.all([
                    fetch('/api/v1/sonarr/options'), fetch('/api/v1/sonarr/requests')
                ]);
                if (!optionResponse.ok) throw new Error((await optionResponse.json()).message || 'Could not read Sonarr options');
                if (!requestResponse.ok) throw new Error('Could not read Sonarr request status');
                const options = await optionResponse.json();
                const requests = await requestResponse.json();
                if (!status.isConnected) return;
                const profile = document.getElementById('setting-sonarr-profile');
                const root = document.getElementById('setting-sonarr-root');
                const profileValue = profile.value;
                const rootValue = root.value;
                profile.innerHTML = '<option value="0">Automatic</option>' + options.qualityProfiles.map(p => `<option value="${Number(p.id)}">${escapeHtml(p.name)}</option>`).join('');
                root.innerHTML = '<option value="">Automatic</option>' + options.rootFolders.map(r => `<option value="${escapeHtmlAttribute(r.path)}">${escapeHtml(r.path)}</option>`).join('');
                if (![...profile.options].some(o => o.value === profileValue)) profile.add(new Option('Saved profile unavailable', profileValue));
                if (![...root.options].some(o => o.value === rootValue)) root.add(new Option('Saved folder unavailable', rootValue));
                profile.value = profileValue;
                root.value = rootValue;
                status.innerHTML = requests.length ? requests.map(r => `<div class="row-item"><div class="row-text"><div class="row-title">${escapeHtml(r.title)}</div><div class="${r.lastError ? 'text-error' : 'hint'}">${escapeHtml(r.lastError || r.status)}</div></div><div class="hint">${Number(r.episodeFileCount)} of ${countLabel(Number(r.episodeCount), 'file')}${Number(r.pendingEpisodes) ? ` · ${countLabel(Number(r.pendingEpisodes), 'episode')} pending` : ''}${Number(r.pendingImports) ? ` · ${countLabel(Number(r.pendingImports), 'import')} pending` : ''}</div></div>`).join('') : '<div class="setting-note">No Sonarr requests yet.</div>';
            } catch (error) { if (status.isConnected) status.textContent = error.message; }
        }

        function updateSonarrGating() {
            const enabled = document.getElementById('setting-sonarr-enabled')?.checked || false;
            const banner = document.getElementById('sonarr-disabled-banner');
            const numbering = document.getElementById('setting-sonarr-numbering');
            const warn = document.getElementById('sonarr-numbering-warn');
            if (banner) banner.hidden = enabled;
            if (warn) warn.hidden = enabled;
            // Disable (grey out) but DON'T uncheck — the checkbox keeps showing the user's saved
            // preference; the greyed state + red warning + banner communicate that it's inactive
            // until Sonarr is connected. The backend already ignores the flag with no Sonarr match.
            if (numbering) numbering.disabled = !enabled;
        }

        async function testSonarrConnection() {
            const btn = document.getElementById('sonarr-test-btn');
            const resultRow = document.getElementById('sonarr-test-result');
            const msg = document.getElementById('sonarr-test-msg');
            const apiKeyVal = document.getElementById('setting-sonarr-apikey')?.value;
            const payload = {
                host: document.getElementById('setting-sonarr-host')?.value || null,
                port: parseInt(document.getElementById('setting-sonarr-port')?.value) || 0,
                useSsl: document.getElementById('setting-sonarr-ssl')?.checked || false,
                urlBase: document.getElementById('setting-sonarr-urlbase')?.value ?? ''
            };
            const showResult = (ok, text) => {
                if (!msg) return;
                msg.className = `info-line ${ok ? 'text-success' : 'text-error'}`;
                msg.innerHTML = `${icon(ok ? 'check' : 'error')} <span>${escapeHtml(text)}</span>`;
            };
            // Only send the key if the user typed a real one; otherwise the server reuses the stored key.
            if (apiKeyVal && apiKeyVal !== '[configured]') payload.apiKey = apiKeyVal;

            if (btn) { btn.disabled = true; btn.textContent = 'Testing...'; }
            if (resultRow) resultRow.style.display = '';
            if (msg) { msg.textContent = 'Testing connection...'; msg.className = 'info-line'; }
            try {
                const res = await fetch('/api/v1/config/sonarr/test', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(payload)
                });
                const data = await res.json().catch(() => ({}));
                const ok = !!data.success;
                const text = data.message || (ok ? 'Connected.' : 'Connection failed.');
                showResult(ok, text);
                showToast(text, ok ? 'success' : 'error');
            } catch (e) {
                showResult(false, 'Test request failed: ' + e.message);
                showToast('Sonarr test failed', 'error');
            } finally {
                if (btn) { btn.disabled = false; btn.textContent = 'Test connection'; }
            }
        }

        // ================== SETTINGS OVERRIDE ==================

        function historyOverrideForm(prefix, values = {}) {
            const selected = (options, saved) => {
                const all = [...options];
                for (const value of saved || []) if (!all.some(option => option.value === value)) all.push({value, label:value});
                return all.map(option => `<option value="${escapeHtmlAttribute(option.value)}" ${(saved || []).includes(option.value) ? 'selected' : ''}>${escapeHtml(option.label)}</option>`).join('');
            };
            const quality = [{value:'',label:'Inherit default'}, ...['best','1080','720','480','360','240','worst'].map(value => ({value,label:value === 'best' ? 'Best available' : value}))];
            return `
                <div class="form-group"><label class="form-label" for="${prefix}quality-video">Video Quality</label><select class="form-select" id="${prefix}quality-video">${selected(quality, [values.videoQuality || ''])}</select></div>
                <div class="form-group"><label class="form-label" for="${prefix}dub-langs">Dub Languages</label><select class="form-select" id="${prefix}dub-langs" multiple>${selected(LANG_OPTIONS, values.dubLanguages)}</select></div>
                <div class="form-group"><label class="form-label" for="${prefix}soft-subs">Subtitle Languages</label><select class="form-select" id="${prefix}soft-subs" multiple>${selected(LANG_OPTIONS, values.softSubs)}</select></div>
                <div class="hint">Empty language lists inherit defaults. Hold Ctrl or Command to select multiple languages.</div>`;
        }

        function historyQueueOverrides(episodeId, source = historyData) {
            for (const series of source) for (const season of series.seasons || []) {
                if (!(season.episodes || []).some(episode => episode.episodeId === episodeId)) continue;
                const parent = series.settingsOverride || {};
                const child = season.settingsOverride || {};
                return {
                    selectedDubs: child.dubLanguages?.length ? child.dubLanguages : parent.dubLanguages?.length ? parent.dubLanguages : null,
                    selectedSubs: child.softSubs?.length ? child.softSubs : parent.softSubs?.length ? parent.softSubs : null
                };
            }
            return {};
        }

        function showSeriesSettingsOverride(seriesId) {
            const series = historyData.find(s => s.seriesId === seriesId);
            if (!series) return;
            
            const modalTitle = document.getElementById('modal-title');
            const modalBody = document.getElementById('modal-body');
            const modalFooter = document.getElementById('modal-footer');
            const modalEl = document.getElementById('modal');
            if (modalTitle) modalTitle.textContent = 'Series Settings Override';
            historyDetailGate.cancel();
            if (modalBody) modalBody.innerHTML = historyOverrideForm('override-', series.settingsOverride);
            if (modalFooter) modalFooter.innerHTML = `
                <button class="header-btn" onclick="closeModal()">Cancel</button>
                <button class="header-btn primary" onclick="saveSeriesSettingsOverride('${escapeJsString(seriesId)}')">Save</button>
            `;
            if (modalEl) modalEl.classList.add('active');
        }
        
        async function saveSeriesSettingsOverride(seriesId) {
            const videoQuality = document.getElementById('override-quality-video')?.value;
            const dubLangs = getMultiSelect('override-dub-langs');
            const softSubs = getMultiSelect('override-soft-subs');
            
            try {
                const res = await fetch(`/api/v1/history/series/${encodeURIComponent(seriesId)}/settings`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({
                        videoQuality,
                        dubLanguages: dubLangs,
                        softSubs: softSubs
                    })
                });
                if (res.ok) {
                    const item = historyData.find(series => series.seriesId === seriesId);
                    if (item) item.settingsOverride = {videoQuality, dubLanguages:dubLangs, softSubs};
                    historyRequestGate.cancel();
                    historyRequest = null;
                    showToast('Series settings saved', 'success');
                    closeModal();
                    await fetchHistoryData();
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Failed to save settings', 'error');
                }
            } catch (e) {
                showToast('Failed to save settings', 'error');
            }
        }
        
        function showSeasonSettingsOverride(seasonId) {
            const season = historyData.flatMap(series => series.seasons || []).find(item => item.seasonId === seasonId);
            if (!season) return;
            const modalTitle = document.getElementById('modal-title');
            const modalBody = document.getElementById('modal-body');
            const modalFooter = document.getElementById('modal-footer');
            const modalEl = document.getElementById('modal');
            if (modalTitle) modalTitle.textContent = 'Season Settings Override';
            historyDetailGate.cancel();
            if (modalBody) modalBody.innerHTML = historyOverrideForm('override-season-', season.settingsOverride);
            if (modalFooter) modalFooter.innerHTML = `
                <button class="header-btn" onclick="closeModal()">Cancel</button>
                <button class="header-btn primary" onclick="saveSeasonSettingsOverride('${escapeJsString(seasonId)}')">Save</button>
            `;
            if (modalEl) modalEl.classList.add('active');
        }
        
        async function saveSeasonSettingsOverride(seasonId) {
            const videoQuality = document.getElementById('override-season-quality-video')?.value;
            const dubLangs = getMultiSelect('override-season-dub-langs');
            const softSubs = getMultiSelect('override-season-soft-subs');
            
            try {
                const res = await fetch(`/api/v1/history/season/${encodeURIComponent(seasonId)}/settings`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({
                        videoQuality,
                        dubLanguages: dubLangs,
                        softSubs: softSubs
                    })
                });
                if (res.ok) {
                    const item = historyData.flatMap(series => series.seasons || []).find(season => season.seasonId === seasonId);
                    if (item) item.settingsOverride = {videoQuality, dubLanguages:dubLangs, softSubs};
                    historyRequestGate.cancel();
                    historyRequest = null;
                    showToast('Season settings saved', 'success');
                    closeModal();
                    await fetchHistoryData();
                } else {
                    const err = await res.json().catch(() => ({}));
                    showToast(err.message || 'Failed to save settings', 'error');
                }
            } catch (e) {
                showToast('Failed to save settings', 'error');
            }
        }
        
        async function downloadSeries(id) {
            if (!confirm(downloadActionLabel() + ': request all episodes in this series?')) return;
            try {
                // Get episodes and add all to queue
                const res = await fetch(`/api/v1/series/${encodeURIComponent(id)}/episodes`);
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const episodes = await res.json();
                let added = 0;
                
                for (const ep of (episodes || [])) {
                    if (ep.id) {
                        const queueRes = await sendDownloadRequest({
                            method: 'POST',
                            headers: { 'Content-Type': 'application/json' },
                            body: JSON.stringify({
                                episodeId: ep.id,
                                ...historyQueueOverrides(ep.id),
                                title: ep.title || 'Unknown',
                                seriesTitle: ep.seriesTitle || 'Unknown',
                                seasonNumber: ep.seasonNumber || 1,
                                ...queueEpisodeIdentity(ep.episode ?? ep.episodeNumber),
                                thumbnailUrl: ep.thumbnailUrl || null,
                                coverArtUrl: ep.coverArtUrl || null,
                                description: ep.description || null
                            })
                        });
                        if ((await readQueueAdmission(queueRes)).added) added++;
                    }
                }
                
                showToast(added ? `Submitted ${added} episode request(s)` : 'Selected episodes are already available or queued.', added ? 'success' : 'info');
            } catch (e) {
                showToast('Failed to queue series', 'error');
            }
        }

        function closeModal() {
            if (sonarrChoiceResolve) { const resolve = sonarrChoiceResolve; sonarrChoiceResolve = null; resolve(null); }
            historyDetailGate.cancel();
            const modal = document.getElementById('modal');
            if (modal) modal.classList.remove('active');
        }

        // ESC key to close modal
        document.addEventListener('keydown', (e) => {
            if (e.key === 'Escape') {
                const modal = document.getElementById('modal');
                if (modal && modal.classList.contains('active')) {
                    closeModal();
                }
                // Also close any open dropdowns (properly remove listeners)
                document.querySelectorAll('.dropdown-menu.active').forEach(d => {
                    removeDropdown(d.id);
                });
                // Close history search popup
                if (historySearchPopupOpen) closeHistorySearchPopup();
                closeMoreSheet();
            }
        });

        function showToast(message, type = 'success') {
            const container = document.getElementById('toast-container');
            if (!container) return;
            const toast = document.createElement('div');
            toast.className = `toast ${type}`;
            const icons = { success: 'check', error: 'error', warning: 'alert' };
            toast.innerHTML = `${icon(icons[type] || 'info')}<span>${escapeHtml(message)}</span>`;
            container.appendChild(toast);
            setTimeout(() => { toast.style.opacity = '0'; toast.style.transform = 'translateX(100%)'; setTimeout(() => toast.remove(), 300); }, TOAST_DISPLAY_DURATION_MS);
        }

        function getHistoryStatusBadge(series) {
            const downloaded = seriesHaveCount(series);
            const total = seriesTotalCount(series);
            if (total === 0) return '<span class="badge">Empty</span>';
            if (downloaded >= total) return '<span class="badge badge-done">Complete</span>';
            if (downloaded > 0) return '<span class="badge badge-downloading">Partial</span>';
            return '<span class="badge">None</span>';
        }

        function formatDownloadSpeed(bytesPerSec) {
            if (!bytesPerSec || bytesPerSec === 0) return '';
            return config?.download?.downloadSpeedInBits
                ? (bytesPerSec * 8 / 1000000).toFixed(1) + ' Mbps'
                : (bytesPerSec / 1000000).toFixed(2) + ' MB/s';
        }

        function formatETA(seconds) {
            if (!seconds || seconds <= 0) return '';
            const h = Math.floor(seconds / 3600);
            const m = Math.floor((seconds % 3600) / 60);
            const s = Math.floor(seconds % 60);
            if (h > 0) return `${h}:${m.toString().padStart(2, '0')}:${s.toString().padStart(2, '0')} left`;
            return `${m}:${s.toString().padStart(2, '0')} left`;
        }

        function getDoingText(progress) {
            if (!progress) return 'Queued';
            // Handle waiting for retry
            if (progress.retryAtUtc) {
                const retryDate = new Date(progress.retryAtUtc);
                if (!isNaN(retryDate.getTime()) && retryDate > new Date()) {
                    const retryTime = retryDate.toLocaleTimeString();
                    const reason = progress.doing && progress.doing.trim().length > 0
                        ? escapeHtml(progress.doing.trim())
                        : 'Retry scheduled';
                    return `${reason} · retrying at ${escapeHtml(retryTime)}`;
                }
            }
            // Use doing if not empty, otherwise derive from state
            if (progress.doing && progress.doing.trim().length > 0) {
                return escapeHtml(progress.doing);
            }
            const state = (progress.state || 'queued').toLowerCase();
            if (state === 'downloading') return 'Downloading...';
            if (state === 'processing') return 'Processing...';
            if (state === 'done') return 'Complete';
            if (state === 'error') return 'Error';
            if (state === 'paused') return 'Paused';
            if (state === 'cancelled') return 'Cancelled';
            return 'Queued';
        }

        let eventSource = null;
        
        function startPolling() {
            // Check auth status periodically
            checkAuthStatus();
            authIntervalId = setInterval(checkAuthStatus, AUTH_NOTIFICATION_THROTTLE_MS);
            const sonarrInterval = setInterval(() => {
                if (document.hidden) return;
                if (['browse', 'seasonal', 'add-download', 'history'].includes(currentPage)) void loadSonarrLibrary();
                if (currentPage === 'settings' && settingsTab === 'sonarr') void loadSonarrRequestSettings();
            }, 60000);
            
            // Use SSE for real-time queue updates instead of polling
            startQueueSSE();
            
            // Keep polling history (no SSE for history yet)
            if (!historyIntervalId) {
                historyIntervalId = setInterval(() => {
                    if (currentPage === 'history') fetchHistoryData();
                }, HISTORY_POLL_INTERVAL_MS);
            }
            
            // Clear intervals and SSE on page unload
            window.addEventListener('beforeunload', () => {
                clearInterval(sonarrInterval);
                if (authIntervalId) clearInterval(authIntervalId);
                if (historyIntervalId) clearInterval(historyIntervalId);
                if (sseReconnectTimeout) clearTimeout(sseReconnectTimeout);
                if (eventSource) {
                    eventSource.close();
                    eventSource = null;
                }
            });
        }
        
        let sseRetryCount = 0;
        let sseReconnecting = false;
        let sseReconnectTimeout = null;

        function startQueueSSE() {
            if (typeof EventSource === 'undefined') {
                console.warn('EventSource not supported, falling back to polling');
                return;
            }
            // Clean up existing connection
            if (eventSource) {
                eventSource.close();
                eventSource = null;
            }
            // Clear any pending reconnect
            if (sseReconnectTimeout) {
                clearTimeout(sseReconnectTimeout);
                sseReconnectTimeout = null;
            }
            if (sseRetryCount >= SSE_MAX_RETRIES) {
                console.error('SSE max retries exceeded. Falling back to polling.');
                startQueuePollingFallback();
                return;
            }
            
            // EventSource cannot set request headers, so when an API key is configured
            // it must travel in the query string (the one place ?apiKey= is required).
            const sseKey = readLocalStorage('cruncharrApiKey');
            eventSource = new EventSource('/api/v1/queue/sse' + (sseKey ? ('?apiKey=' + encodeURIComponent(sseKey)) : ''));
            
            eventSource.onmessage = (event) => {
                try {
                    const data = JSON.parse(event.data);
                    updateQueueData(data.items || []);
                    // Also refresh stats on SSE update so stat cards stay current
                    fetchQueueStats();
                } catch (e) {
                    console.error('Failed to parse SSE data:', e);
                }
            };
            
            eventSource.onerror = (error) => {
                if (sseReconnecting) return;
                sseReconnecting = true;
                console.error('SSE connection error:', error);
                if (eventSource) {
                    eventSource.close();
                    eventSource = null;
                }
                sseRetryCount++;
                const delay = Math.min(SSE_BASE_RETRY_DELAY_MS * Math.pow(2, sseRetryCount), SSE_MAX_RETRY_DELAY_MS);
                sseReconnectTimeout = setTimeout(() => {
                    sseReconnecting = false;
                    if (!eventSource) {
                        startQueueSSE();
                    }
                }, delay);
            };
            
            eventSource.onopen = () => {
                sseRetryCount = 0;
            };
        }
        
        let lastAuthWarning = 0;
        async function checkAuthStatus() {
            const controller = new AbortController();
            const timeoutId = setTimeout(() => controller.abort(), AUTH_STATUS_TIMEOUT_MS);
            try {
                const res = await fetch('/api/v1/auth/status', { signal: controller.signal });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const status = await res.json();
                authStatus = status;
                
                const now = Date.now();
                const needsDownloadAccess = queueData.some(item =>
                    ['queued', 'downloading', 'paused'].includes(String(item.downloadProgress?.state || '').toLowerCase()));
                if (needsDownloadAccess && (!status.isAuthenticated || !status.hasPremium) &&
                    now - lastAuthWarning > AUTH_WARNING_THROTTLE_MS) {
                    lastAuthWarning = now;
                    showToast('Log in to a Crunchyroll Premium account to download queued episodes.', 'warning');
                }
            } catch (e) {
                // Only log once to avoid console spam
                if (!window._authCheckFailed) {
                    window._authCheckFailed = true;
                    console.warn('Auth status check failed (will retry silently):', e.message);
                }
            } finally {
                clearTimeout(timeoutId);
            }
        }
        
        function updateConnectionStatus(isConnected) {
            const el = document.getElementById('connection-status');
            if (el) {
                // connection-status is now the status dot inside the version pill.
                el.className = `status-dot ${isConnected ? 'ok' : 'error'}`;
                const pill = el.closest('.version-pill');
                if (pill) pill.title = isConnected ? 'Connected' : 'Disconnected';
            }
        }

        // Resolve a Crunchyroll avatar (bare filename -> full URL; pass through real URLs)
        function resolveAvatarUrl(avatar) {
            if (!avatar) return null;
            if (/^https?:\/\//i.test(avatar)) return avatar;
            return 'https://static.crunchyroll.com/assets/avatar/170x170/' + avatar;
        }

        // Top-right profile chip: show the logged-in account icon + username
        async function updateTopbarProfile() {
            const chip = document.getElementById('topbar-profile');
            const nameEl = document.getElementById('topbar-profile-name');
            const avatarEl = document.getElementById('topbar-profile-avatar');
            if (!chip) return;
            try {
                const res = await fetch('/api/v1/auth/status');
                if (!res.ok) throw new Error('status');
                const s = await res.json();
                if (s.isAuthenticated) {
                    // The account username is often empty; the meaningful label is the active
                    // profile name. Fall back to username, then a generic "Account".
                    const selected = Array.isArray(s.multiProfile) ? s.multiProfile.find(p => p.isSelected) : null;
                    const displayName = (selected && selected.profileName)
                        || (s.username && s.username !== '???' ? s.username : '')
                        || 'Account';
                    chip.classList.remove('hidden');
                    if (nameEl) nameEl.textContent = displayName;
                    if (avatarEl) avatarEl.innerHTML = artwork(resolveAvatarUrl(s.avatar), 'user');
                } else {
                    chip.classList.add('hidden');
                }
            } catch (e) {
                chip.classList.add('hidden');
            }
        }

        function startQueuePollingFallback() {
            if (window._queuePollInterval) clearInterval(window._queuePollInterval);
            window._queuePollInterval = setInterval(() => {
                if (currentPage === 'downloads') {
                    fetchDownloads();
                    fetchQueueStats();
                }
            }, 5000);
        }
