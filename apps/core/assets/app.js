// Nex — premium overlay UI controller.
//
// Owns the search input + result list locally so navigation has zero
// round-trip latency. Talks to Rust through `window.ipc.postMessage`
// (JSON) and receives state via WebView2 `message` events.

(function () {
  "use strict";

  const $ = (id) => document.getElementById(id);
  const input = $("query");
  const list = $("list");
  const statusEl = $("status");
  const panel = $("panel");
  const searchIcon = $("search-icon");
  const bodyEl = $("body");
  const footerEl = $("footer");
  const tabsEl = $("tabs");
  const quickLaunchPins = $("quick-launch-pins");
  const quickLaunchWrap = $("quick-launch-wrap");
  quickLaunchPins.addEventListener("wheel", (e) => {
    if (quickLaunchPins.scrollWidth <= quickLaunchPins.clientWidth) return;
    if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
      quickLaunchPins.scrollLeft += e.deltaY;
      e.preventDefault();
    }
  }, { passive: false });
  quickLaunchPins.addEventListener("scroll", () => updatePinNav(), { passive: true });
  window.addEventListener("resize", () => { sizePinViewport(); updatePinNav(); });
  const powerBtnTop = $("power-btn-top");
  const powerMenuTop = $("power-menu-top");
  const powerConfirmTop = $("power-confirm-top");
  const powerConfirmTitleTop = $("power-confirm-title-top");
  const powerConfirmYesTop = $("power-confirm-yes-top");
  const powerPanelTop = $("power-panel-top");
  const contextMenu = $("context-menu");
  const completionEl = $("completion");
  const updateNotice = $("update-notice");
  const updateBtn = $("update-btn");
  const updateBtnLabel = updateBtn.querySelector("span");
  const whatsNewBtn = $("whats-new-btn");
  const whatsNewItems = $("whats-new-items");
  const whatsNewTips = $("whats-new-tips");
  const whatsNewScroll = $("whats-new-scroll");
  const mediaPlatter = $("media-platter");
  const mediaDiscInitials = $("media-disc-initials");
  const mediaDiscArt = $("media-disc-art");
  const mediaTitle = $("media-title");
  const mediaArtist = $("media-artist");
  const mediaProgressFill = $("media-progress-fill");
  const mediaProgressKnob = $("media-progress-knob");
  const mediaPos = $("media-pos");
  const mediaDur = $("media-dur");
  const mediaPlayIcon = $("media-play-icon");
  const mediaPauseIcon = $("media-pause-icon");
  const mediaEq = $("media-eq");
  const mediaVolumeInline = $("media-volume-inline");
  const mediaVolumeSlider = $("media-volume-slider");
  const mediaVolIcon = $("media-vol-icon");
  const mediaMuteIcon = $("media-mute-icon");
  const mediaDots = $("media-dots");
  const mediaLive = $("media-live");
  const chatView = $("chat-view");
  const chatScroll = $("chat-scroll");
  const chatMessagesEl = $("chat-messages");
  const chatJumpBottom = $("chat-jump-bottom");
  const chatEmpty = $("chat-empty");
  const chatInput = $("chat-input");
  const chatSendButton = $("chat-send-button");
  const chatAttachButton = $("chat-attach-button");
  const chatFilePicker = $("chat-file-picker");
  const chatFilePickerBack = $("chat-file-picker-back");
  const chatFilePickerClose = $("chat-file-picker-close");
  const chatFilePickerLocation = $("chat-file-picker-location");
  const chatFilePickerError = $("chat-file-picker-error");
  const chatFilePickerTruncated = $("chat-file-picker-truncated");
  const chatFilePickerItems = $("chat-file-picker-items");
  const chatFilePickerLoading = chatFilePicker.querySelector(".chat-file-picker-state.is-loading");
  const chatFilePickerEmpty = chatFilePicker.querySelector(".chat-file-picker-state.is-empty");
  const chatFilePickerCount = $("chat-file-picker-count");
  const chatFilePickerCancel = $("chat-file-picker-cancel");
  const chatFilePickerAdd = $("chat-file-picker-add");
  const chatScopeChip = $("chat-scope-chip");
  const chatScopeClear = $("chat-scope-clear");
  const chatScopeMenu = $("chat-scope-menu");
  const chatScopeMenuPath = $("chat-scope-menu-path");
  const chatScopeMenuList = $("chat-scope-menu-list");
  const chatScopeMenuError = $("chat-scope-menu-error");
  const chatScopeMenuEmpty = $("chat-scope-menu-empty");
  const chatScopeMenuLoading = $("chat-scope-menu-loading");
  const chatMenuScrim = $("chat-menu-scrim");
  const chatContextSelection = $("chat-context-selection");
  const chatNotice = $("chat-notice");
  const chatLiveStatus = $("chat-live-status");
  const chatSettings = $("chat-settings");
  const chatProviderInput = $("chat-provider");
  const chatProviderButton = $("chat-provider-button");
  const chatProviderChoice = $("chat-provider-choice");
  const chatProviderOptions = $("chat-provider-options");
  const chatModelInput = $("chat-model");
  const chatModelSelect = $("chat-model-select");
  const chatModelChoice = $("chat-model-choice");
  const chatModelOptions = $("chat-model-options");
  const chatModelSearch = $("chat-model-search");
  const chatModelResults = $("chat-model-results");
  const chatBaseUrlInput = $("chat-base-url");
  const chatApiKeyInput = $("chat-api-key");
  const chatSaveButton = $("chat-save-button");
  const chatRemoveKeyButton = $("chat-remove-key-button");
  const chatSaveStatus = $("chat-save-status");
  let chatSavePending = null;
  let chatSaveTimer = 0;
  let chatSettingsDirty = false;
  const chatEndpointField = $("chat-endpoint-field");
  const chatKeyField = $("chat-key-field");
  const chatConnectButton = $("chat-connect-button");
  const chatDisconnectButton = $("chat-disconnect-button");
  const chatCheckButton = $("chat-check-button");
  const chatConnectionHint = $("chat-connection-hint");
  const chatHistory = $("chat-history");
  const CHAT_HISTORY_KEY = "nex.chat.history.v1";
  let chatOpen = false;
  let chatReturnToMedia = false;
  let chatStreaming = false;
  // A call the model wants to make that waits for the user. Held separately
  // from chatStreaming because the two look identical in the UI but behave
  // differently: streaming ends on its own, this does not.
  let chatPendingAction = null;
  // The action that was just approved, while it runs. Kept outside the
  // transcript model on purpose: the clock ticks once a second and a full
  // re-render per tick would rebuild every message to move one number.
  let chatRunningAction = null;
  let chatRunningTimer = 0;
  // Set when the step limit stopped a request, so the transcript can offer a
  // Continue control instead of asking the user to type "continue".
  let chatLimitReached = null;
  let chatActiveRequest = null;
  let chatSelectedFiles = [];
  let chatFilesLoading = false;
  let chatContextSelectionEpoch = 0;
  let chatFilePickerOpen = false;
  let chatPickerRequested = false;
  let chatPickerOpenTimeout = 0;
  let chatPickerOperationTimeout = 0;
  const CHAT_PICKER_OPERATION_TIMEOUT_MS = 30_000;
  let chatPickerLoading = false;
  let chatPickerListing = null;
  // The working-folder dropdown. It owns its own listing (not the attachment
  // picker's) because it is a small anchored menu, not a modal.
  let scopeMenuOpen = false;
  let scopeMenuPath = "";
  let scopeMenuEntries = [];
  let scopeMenuError = "";
  let scopeMenuLoading = false;
  let scopeMenuFocusAfterLoad = false;
  let chatPickerErrorMessage = "";
  let chatPickerFocusAfterListing = false;
  const chatPickerSelectedIds = new Set();
  let chatConfig = { provider: "codex", baseUrl: "https://api.openai.com/v1", model: "gpt-6-luna", configured: false, hasKey: false, accountConnected: false };
  let chatModels = [];
  let chatModelsProvider = "";
  let chatModelsLoading = false;
  let chatModelsTimer = 0;
  let chatModelsAttempts = 0;
  let lastModelsPayload = null;
  let chatConnectionTimer = 0;
  let chatConnectTimer = 0;
  let chatDisconnectTimer = 0;
  let chatConnectionCheckPending = false;
  let chatConversations = loadChatConversations();
  let chatConversationId = "";
  let chatMessages = [];
  let chatRenderFrame = 0;
  let chatStreamMessageId = "";
  let chatStreamOffset = 0;
  let chatRecognition = null;
  let chatAutoSendVoice = false;
  let chatVoiceTranscript = "";

  // Now-playing media state pushed by Rust ({active,title,artist,...}).
  // Tab opens the media view only when a session is active; otherwise
  // Tab keeps its normal input-select behavior.
  let mediaState = null;
  let mediaOpen = false;
  let mediaRefreshTimer = 0;

  // Post-update What's New: Rust pushes `whatsNewPending` ("x.y.z") once
  // per installed version. While set, the update notice opens the
  // dedicated view instead of running an update check.
  let updateAvailable = false;
  let updateConfirmTimer = 0;
  // Window during which a glass material flip eases instead of snapping.
  let glassFadeTimer = 0;
  // Last visibility the page was told about; identifies the show push.
  let overlayVisible = false;
  let whatsNewPending = null;
  let whatsNewOpen = false;
  let whatsNewContent = null;
  // Seen is reported when the page has been on screen, not when it is asked
  // for. Opening used to spend the pending version immediately, so a click
  // followed by the panel hiding before the first frame left the release
  // unread with no way back to it.
  let whatsNewPainted = false;
  let whatsNewSeenSent = false;

  // Local mirror of pushed state.
  let rows = [];
  // Rows snapshot for event handlers on reused nodes (they must read the
  // CURRENT row for the live index, not the row captured at creation).
  let currentRows = [];
  let appLibrary = null;
  let paintedRowsRevision = null;
  let paintedQuery = "";
  let selected = 0;
  let queryEcho = ""; // last query Rust pushed back (avoid input clobber)
  let lastQuerySent = "";
  let inCommandMode = false;
  let completion = ""; // Rust-pushed command title for completionQuery
  let completionQuery = "";
  let searchComposing = false;
  let pushedPlaceholder = ""; // last placeholder Rust pushed (null-safe)
  let rowMap = new Map(); // index → HTMLElement for O(1) selection toggle
  let lastRowSig = ""; // content signature — gates entrance stagger re-animation
  let hasAnimatedFirstShow = false; // stagger only fires for the first rows ever shown
  let quickLaunchItems = []; // Quick Launch items for idle state
  let compactView = false;
  let quickLaunchPinsKey = null;
  // Active category tab. Filtering is client-side: hidden rows keep their
  // Rust-side index, so submit/pin/context-menu still address the right row.
  let activeTab = "all";
  let pendingShow = false; // show occurred, waiting for first real results
  // Last cursor position — lets a re-render keep the selection under a
  // stationary mouse (hover only fires on mousemove).
  let lastMouseX = -1;
  let lastMouseY = -1;
  document.addEventListener(
    "mousemove",
    (e) => {
      lastMouseX = e.clientX;
      lastMouseY = e.clientY;
    },
    { passive: true }
  );

  // Blank panel space still focuses the search box, but never moves the
  // overlay. Interactive controls keep their own mouse behavior.
  const FOCUS_BLOCKED = "input, button, textarea, select, .row, [role='button'], #context-menu, #media-progress, .power-panel, .power-confirm";
  panel.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    if (!contextMenu.classList.contains("hidden") && !e.target.closest("#context-menu")) {
      hideContextMenu();
    }
    if (e.target.closest(FOCUS_BLOCKED) || e.target.isContentEditable) return;
    e.preventDefault();
    input.focus();
    input.select();
  });

  // Persistent icon cache — survives DOM rebuilds across state pushes.
  // Key: icon path (string), Value: data URI (string).
  const iconCache = new Map();
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // Themed fallback shown while real icon loads (cold cache).
  // 128×128 app icons, base64-encoded PNGs.
  const PLACEHOLDER_ICON_LIGHT = "data:image/png;base64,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";
  const PLACEHOLDER_ICON_DARK = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAIAAAACACAYAAADDPmHLAAAACXBIWXMAADsOAAA7DgHMtqGDAAAAGXRFWHRTb2Z0d2FyZQB3d3cuaW5rc2NhcGUub3Jnm+48GgAABwRJREFUeJztnWmoVVUUx39PcyjNzIREcSBNy6I0/WBppkFpg0EaRDZ+qDBooByCJg0qzC9ZGWQUNqJpIjlkgVlKWpIRRuoLwZdm9tSnVlqaw7MPW/C9d88675x7z3C9+/+D9eUMe6+79v+es/c65+wNQgghhBBCCCGEEEKIyqcqgTLaAaOA4UAfoCPQNoFyBRwA6oDNwOfAd0B9rh41YDCwCPgXOCHLxGqBmcD5EdonNXoA83BKzDsgvtoBYBrQJrypkucqnArzDoDM2VqgS2iLJcgdwH8p/yBZfNsOXBTSbokwFDic8w+V2bYV6Gy2Xon0AHaXwY+UhdsKoIXRhiZRhoHzgNsjHLcNWA7UAH/GdUQUUIXr7fcHbgA6RDjnPuC9JJ0YTPO9/RpgHMnkFEQwZwFPA4cIb4ttJJyDWdRMhd+S4r1HFDAElxgKa5MHk6qsHeFJnhrU+HkwEjiG3S5fJFXRuJBKTgBjk6pIxOYd7HY5gkvHl8zMkEq2ont+nvQn/M85OmpBYcOGPiH7lp+sqDlaAROBT3GqvaKZ40cDHwKfAPcSLrKewGvAUuAF4JwI/lQKm4BfQ/aHtV1k1mArbGKE86s4JZSGl6cRxvH3B9TzinFsL2B/k2Orcf0WX/gSu32eTaKC9SEVROlpXmucuybg2CqCe7f1QLeA42cbZT8S6ZdVBgux2+fFqIXEzhzFoK+xvV/AtvNOWlOqjHLilC1CSFMAPxnbNwRsqwN2Bmw/BmwssWwRQpoCWIvr0DXkIDDFOP5RXIM3ZBruOURTXgJ2NNm2joTToD5wRsrl34PrCI4EduFGAjXGsQtxma7xwJm4kYOV1NgFXA5MwPV4fwDexnUyRUKU2gkU6VL2nUBxGiABeI4E4DkSgOcUOwoYBZybpCMiNlYyLBbFCmAsehxcEegW4DkSgOdIAJ4jAXiOBOA5EoDnSACeIwF4jgTgORKA50gAniMBeI4E4DkSgOdIAJ4jAXiOBOA5EoDnSACeIwF4jgTgORKA50gAniMBeI4E4DkSgOdIAJ4jAXiOBOA5EoDnSACeIwF4jgTgOWlPFFnp1AOrgY+BLbjZS1sDFwDDgJuAi3PzrkTCJoqUuenaL4wQxz7AE8BXwNGMfIs8UWQYEoBtUyhuxZROwJ24K8ZfKfonAaRoz5QS1Aa0xN0mpgO/JOyjBJCSrSgpouFcAjwJfAMcL9FPCSAFO4pbrCkLuuIm5F5K+NJ9JQtAw8DorMAt1hREb+ADYDOwCpgKDCyhrp3AW8DNuJVUrsMtkBW0qEZq6ArQ2B424tQb2Gucsx14Azezaptm4h2FFsAg3EIaYe2jW0AKNsyI0/sRz/8bWIBbRCNofaRi6A08Dqyk8RBTAkjBLjPitKmIso7hbhWTSGjOX9zczeNxq71by/LEQgJobAOMOH2dQNnVwAzgatzwMDPUCYzOpcb2lQmU3Q+YjEsr7wbm424VHRIou2h0BWhs1iqmA1Ks8yguL/AY0N2oPzUkgMa2JSRWNRn5sBGXORxGBot3SwCFZq1M+noOvuzCjUDGkMwQswAJoNAmG7G6Pme//gGW4LKHXQwfYyMBFNpqI1atSffpXhw7dtLPyUBPw99ISADBwe1sxGt+GfjX1I4Azxv+AhoGxqUlcKOxb3GWjkSkFfAccJt1gAQQnzHG9s8oXPy6XLjL2iEBxGc00DZg+z5gTca+RMVMKEkA8WkPXGPsW5KlIzEwhRkmgEMpOFIp3GJsL8d+QDV2FjNUALuT96ViGENwJm4L7qWQcmAH7rHwlbjbUyBh3wVUJ+1RBdEd9wzgx4B9i8nvW4A6YDkuQ7gS991C0Ywg/3FsOdtUI25DM/ajjlMp4UQ/9GkJ7Mn4x5xOtt6IWwugNuW695JSozdldso/5HS2eqCbEbc5KdS3j1ON3sqoN3G64R405B3scrUJRtxuTaj848Bc3EuluX3HOSPEQd9tmRGz9rhhdKmNb6Zws6Q9sIH8g12Odhg424jbshLLnmuUmyhRMoEHcYkP5QUKaYP7aCOIUrOC75Z4fuIMAn4n/39dudkcI15dcR3FYsrcQ4YdvTh0BdaRf9DLyeqwX+X+vsgyZ5stkDBxHwbtBIYDE3FjUeG+8hli7Cv2NrCgyPMypSPwFC4hUuylrlJsuhGjgUWUtYcMh3xJvVrcHXdl6Iv7RCmVt1TLmK3Ay8a+GqBXjLLeBB4q1SFRPswi3hVgZD5uirQYRfTGryXjbwNF+sR5ZXxWTj6KlIn6yvjwvBwU6XI3zTf+H+jyX7F0ovlJIl/NzTuRCasIF4A1BY2oECZhN/5v6BX9iqcH7lu9IAEkMqmTKH+mUtj41bjsaS6o15ktq4CfcY96a4GPgAeA/Xk6JYQQQgghhBBCCCGEqHT+B5/OVCca4VsnAAAAAElFTkSuQmCC";
  const FOLDER_ICON = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAIAAAACACAYAAADDPmHLAAAABHNCSVQICAgIfAhkiAAAAAlwSFlzAAADsQAAA7EB9YPtSQAAABl0RVh0U29mdHdhcmUAd3d3Lmlua3NjYXBlLm9yZ5vuPBoAAAOpSURBVHic7dhPa1xlGIbx63nndKympaQqiTaLWkNsaRrE9nOYSBpcCC5c6F6FgAspFMQ2rl24cuFC6miTqIjfoUEw/tmEuqmhG0VqoCaZnMfFOFWa2ARNzjtznvu3mhnO4h7mmjMvAyIiIiIiIiIiIiIiIiJST7bTi/79THOr5AXcJ914zmAEGKh4Wwn8ZvCTwzck+7rxyMAX9tSHf1S8o9a2BdD+bnoat6vAqQx7dvOLG+8XxcacnV78PfeYOrgXgF+babTP+BWDN3IO2qPbOK8UE62vcg/pd6n7oI8+fIBhjC83ly9eyj2k3xncu+23co/5L8x5uzHRupx7R7+yzoHPf6Q3f/P3wsFfLs59+lHuIf3I2sszL4J/nHvI/+Il6ecVbONu7iW9ZA24BSyBL3D72Ly9trR5/0UJfKr6bfvMEuXwSWgUuZf0kiPAaeAlsGsM3/nBPx/b9lknh/PVbzsARZNy6CTYjn9tCIxS+nWfH3vXL/19+E8GT+RctZ/88ADl8dq8nYNhPsuzY+90nyY6t4ra8GOP40eP557R28xnfXF0EsDayxc995595yVpdQVb16HwAW6y3jyTdr+uD1nqnAd0KHyQUzTXn69nAKBD4V5YmqxvAOhQuDu/UOsAQIfCXZyofQAA5WMn8Icezj2jFx0NEYAOhf8uRgDQORQ++TQUzdxLekqcAAA/dJitkWcoB4c7PwkW6u3vKN49MSV8cAgfHMq9pCfoKxCcAghOAQSnAIJTAMEpgOAUQHAKIDgFEJwCCE4BBKcAglMAwSmA4BRAcAogOAUQnAIITgEEpwCCUwDBKYDgFEBwCiA4BRCcAghOAQSnAIJTAMEpgOAUQHAKIDgFEJwCCE4BBKcAglMAwSmA4BRAcAogOAUQnAIITgEEpwCCUwDBKYDgFEBwCiA4BRCcAghOAQSnAIJTAMEpgOAUQHAKIDgFEJwCCE4BBKcAglMAwSmA4BRAcAogOAUQnAIITgEEpwCCUwDBJWAt9wjJ5k5y89XcKyQPh9VkpS3lHiJ5GNxImM/nHiKZJFtIjfVHrwMrubdI5W42YDHZhQ82gdnca6Rizut29pONBFCca33m8F7uTVINN64UE60F+Mf/AMX4+Kzjc/lmSRXcuVqcHX+r+9zuv6D97fQUZnPAaKXL5KCt4LzZ/eZ3bQsAwG+8emir+esUxqTDeYMR4EglM2W/rDncMlgi2Xzj7uDCX+c9EREREREREREREREREQnhTy52wK21rlFtAAAAAElFTkSuQmCC";
  const FILE_PLACEHOLDER_ICON = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAMAAACdt4HsAAAAA3NCSVQICAjb4U/gAAAACXBIWXMAAAG7AAABuwE67OPiAAAAGXRFWHRTb2Z0d2FyZQB3d3cuaW5rc2NhcGUub3Jnm+48GgAAAEtQTFRF////3ubv09zp4ufws7/Lz9rm4ufv4ufwy9fky9bknay6oa+9pLK/sLzJtcDNydXjztnmz9nm09zo1d7p2uDp3OPt3ePt3uTu4ufw0km01gAAAAp0Uk5TAB86p8Dh5vD9/i9D6pkAAADNSURBVFjD7dfLEsIgDAVQKhYrSlHrI///pS4c+7LkRjLVDXefMxMumxjTp7KOktkamGpHTDwWLLEAFhwAoEAIQAIGgCAAeEECsIII4AQZwAhCIC1IgaTAA0cs8EDrocAD1wMUCAgt2oJgujgkCxgLecBIyAQGAQLBzxKmQjbwFnJX6AUF8BI0AHVagC5a4KEFaF3g4wcs/IZ1gf+/QWmhtFBaKC2UFphHDL8GSgsKwMnn77H5+vSdzJ9jnTi+b6coyn6zeL5bJ5tv6tH8Ezzc5sExY4ClAAAAAElFTkSuQmCC";
  function folderIcon() { return FOLDER_ICON; }
  // "Show all apps" entry icon — apps grid with a plus, neutral gray.
  const SHOW_ALL_APPS_ICON = "data:image/svg+xml," + encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#888888" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><path d="M17.5 14v7M14 17.5h7"/></svg>`
  );
  // Transparent 1px GIF — cold-cache icon slot. Avoids flashing a wrong
  // placeholder glyph; patchIcons() pops the real icon in when decoded.
  const BLANK_ICON = "data:image/gif;base64,R0lGODlhAQABAAAAACwAAAAAAQABAAA=";
  function filePlaceholderIcon() { return FILE_PLACEHOLDER_ICON; }
  function placeholderIcon() {
    return document.documentElement.dataset.theme === "light" ? PLACEHOLDER_ICON_DARK : PLACEHOLDER_ICON_LIGHT;
  }

  const WEB_ICON_LIGHT = "data:image/png;base64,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";
  const WEB_ICON_DARK = "data:image/png;base64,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";
  function webIcon() {
    return document.documentElement.dataset.theme === "light" ? WEB_ICON_DARK : WEB_ICON_LIGHT;
  }

  // A broken fallback must not cause a fresh request on every error event.
  function setIconFallback(img, fallback) {
    if (img.src !== fallback) img.src = fallback;
  }

  // ── command-row glyph icons (@ command mode) ─────────────
  // Inline SVGs (stroke follows --text via currentColor) — no icon decode,
  // no cache. Keyed by the Rust-pushed commandKind; anything unknown gets
  // the generic bolt. Each factory returns a fresh <svg>.
  function cmdSvg(paths, strokeWidth) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("width", "24");
    svg.setAttribute("height", "24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", String(strokeWidth || 1.6));
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    svg.innerHTML = paths;
    return svg;
  }
  const COMMAND_ICONS = {
    clipboard: () => cmdSvg('<rect x="5" y="4" width="14" height="17" rx="2.5"/><path d="M9 4.5V3.6a1.6 1.6 0 0 1 1.6 -1.6h2.8a1.6 1.6 0 0 1 1.6 1.6v0.9"/><line x1="8.6" y1="10" x2="15.4" y2="10"/><line x1="8.6" y1="13.5" x2="15.4" y2="13.5"/>'),
    logs: () => cmdSvg('<rect x="5" y="3.5" width="14" height="17" rx="2.5"/><line x1="8.6" y1="9.5" x2="15.4" y2="9.5"/><line x1="8.6" y1="13" x2="15.4" y2="13"/><line x1="8.6" y1="16.5" x2="12.4" y2="16.5"/>'),
    config: () => cmdSvg('<line x1="4" y1="7" x2="20" y2="7"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="17" x2="20" y2="17"/><circle cx="9" cy="7" r="2" fill="var(--bg)"/><circle cx="14.5" cy="12" r="2" fill="var(--bg)"/><circle cx="8" cy="17" r="2" fill="var(--bg)"/>'),
    update: () => cmdSvg('<path d="M20 12a8 8 0 1 1-2.34-5.66"/><polyline points="20.5 3.5 20 8 15.5 7.4"/>'),
    uninstall: () => cmdSvg('<path d="M4.5 6.5h15"/><path d="M9.5 6.5V4.9a1.4 1.4 0 0 1 1.4 -1.4h2.2a1.4 1.4 0 0 1 1.4 1.4v1.6"/><path d="M6.2 6.6l0.9 13a1.6 1.6 0 0 0 1.6 1.4h6.6a1.6 1.6 0 0 0 1.6 -1.4l0.9 -13"/>'),
    folder: () => cmdSvg('<path d="M3.5 6.2a1.8 1.8 0 0 1 1.8 -1.8h4.2l2.2 2.4h6.9a1.7 1.7 0 0 1 1.7 1.7v9.4a1.9 1.9 0 0 1-1.9 1.9H5.3a1.8 1.8 0 0 1-1.8 -1.8z"/>'),
    create_folder: () => cmdSvg('<path d="M3.5 6.2a1.8 1.8 0 0 1 1.8 -1.8h4.2l2.2 2.4h6.9a1.7 1.7 0 0 1 1.7 1.7v9.4a1.9 1.9 0 0 1-1.9 1.9H5.3a1.8 1.8 0 0 1-1.8 -1.8z"/><line x1="12" y1="11.5" x2="12" y2="17.5"/><line x1="9" y1="14.5" x2="15" y2="14.5"/>'),
    file: () => cmdSvg('<path d="M6.5 3.8h7.2L18 8v11.2a1.3 1.3 0 0 1-1.3 1.3H7.8a1.3 1.3 0 0 1-1.3 -1.3z"/><polyline points="13.4 3.9 13.4 8.1 17.9 8.1"/>'),
    create_file: () => cmdSvg('<path d="M6.5 3.8h7.2L18 8v11.2a1.3 1.3 0 0 1-1.3 1.3H7.8a1.3 1.3 0 0 1-1.3 -1.3z"/><polyline points="13.4 3.9 13.4 8.1 17.9 8.1"/><line x1="10" y1="14.5" x2="14" y2="14.5"/><line x1="12" y1="12.5" x2="12" y2="16.5"/>'),
    url: () => cmdSvg('<circle cx="12" cy="12" r="8.2"/><path d="M4 12h16"/><path d="M12 3.8c2.6 2.3 3.9 5 3.9 8.2s-1.3 5.9-3.9 8.2c-2.6-2.3-3.9-5-3.9-8.2s1.3-5.9 3.9-8.2z"/>'),
    web: () => cmdSvg('<circle cx="12" cy="12" r="8.2"/><path d="M4 12h16"/><path d="M12 3.8c2.6 2.3 3.9 5 3.9 8.2s-1.3 5.9-3.9 8.2c-2.6-2.3-3.9-5-3.9-8.2s1.3-5.9 3.9-8.2z"/>'),
    settings: () => cmdSvg('<line x1="4" y1="7" x2="20" y2="7"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="17" x2="20" y2="17"/><circle cx="9" cy="7" r="2"/><circle cx="14.5" cy="12" r="2"/><circle cx="8" cy="17" r="2"/>'),
  };
  const ICON_GENERIC_COMMAND = () => cmdSvg('<path d="M12.6 3.2L6.4 12.4h4.4L9.8 20.8 17.6 9.6h-4.2z"/>');

  const FLAT_IPC_PAYLOADS = new Set(["chatConfigure", "chatFetchModels", "chatSend", "chatCancel", "chatConfirmAction", "chatPickFiles", "chatListFolder", "chatAttachPaths", "chatPickerNavigate", "chatPickerAdd"]);
  function post(t, v) {
    try {
      const message = v === undefined ? { t } : FLAT_IPC_PAYLOADS.has(t) ? { t, ...v } : { t, v };
      window.ipc.postMessage(JSON.stringify(message));
    } catch (_) {}
  }

  // Receive state from Rust via WebView2 PostWebMessageAsJson
  // (fire-and-forget, never blocks the host event loop). The
  // WebView2 runtime already parsed the JSON — e.data is a JS object.
  if (window.chrome?.webview) {
    window.chrome.webview.addEventListener("message", (e) => {
      try { nex.apply(e.data); } catch (_) {}
    });
  }
  // CIQ-236: the host cannot see whether this page is still running while the
  // panel is hidden. Two seconds apart is fast enough to notice a renderer that
  // stopped, and slow enough to cost nothing.
  setInterval(() => {
    try { post("heartbeat", Math.round(performance.now())); reportDockRecovery(dockEpoch); } catch (_) {}
  }, 2000);

  // ── toast notification ────────────────────────────────────
  // ── pin/unpin icons ────────────────────────────────────────
  const pinIconSvg = `<svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="var(--text-faint)" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 3L5 15L9 11L13 15L13 3Z"/></svg>`;
  const pinIconPinnedSvg = `<svg width="18" height="18" viewBox="0 0 18 18" fill="var(--text-faint)" stroke="none"><path d="M5 3L5 15L9 11L13 15L13 3Z"/></svg>`;
  const addIconSvg = `<svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="var(--text-faint)" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 3L5 15L9 11L13 15L13 3Z"/></svg>`;

  function createPinIcon(item, index) {
    const pinIcon = document.createElement('div');
    pinIcon.className = 'pin-icon' + (item.pinned ? ' pinned' : '');
    pinIcon.innerHTML = item.pinned ? pinIconPinnedSvg : pinIconSvg;
    pinIcon.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      const target = item.url || item.path || item.title;
      if (item.pinned) {
        post('unpin', target);
      } else {
        post('pin', target);
      }
      input.focus();
    });
    return pinIcon;
  }

  function isItemPinned(filePath) {
    if (!filePath) return false;
    const normalized = normalizePinTarget(filePath);
    return quickLaunchItems.some(item => {
      const itemPath = normalizePinTarget(item.url || item.path || '');
      return itemPath === normalized && item.pinned;
    });
  }

  function normalizePinTarget(target) {
    const value = String(target || '').trim();
    if (/^https?:\/\//i.test(value)) {
      try { return new URL(value).toString().toLowerCase(); } catch (_) {}
    }
    return value.replace(/\\/g, '/').toLowerCase();
  }

  function createAddIcon(item) {
    const addIcon = document.createElement('div');
    // Canonical index identity (`pinPath`), not the resolved launch target:
    // `filePath` is a real path for apps, which no index row is pinned under,
    // so pin state never matched and the click stored an unusable path.
    const target = item.pinPath || item.url || item.filePath || item.icon;
    const pinned = isItemPinned(target);
    addIcon.className = 'add-icon' + (pinned ? ' pinned' : '');
    addIcon.innerHTML = pinned ? pinIconPinnedSvg : addIconSvg;
    addIcon.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      if (target) post(pinned ? 'unpin' : 'pin', target);
      input.focus();
    });
    return addIcon;
  }

  // ── render ───────────────────────────────────────────────
  function tabMatches(r) {
    if (activeTab === "all") return true;
    if (r.role === "header" || r.role === "status") return true;
    const kind = r.kind || "";
    switch (activeTab) {
      case "apps":
        return kind === "app" || r.role === "quick_launch" || r.role === "show_all_apps";
      case "files":
        return kind === "file";
      case "folders":
        return kind === "folder";
      default:
        return true;
    }
  }

  function selectableIndices() {
    const out = [];
    rows.forEach((r, i) => {
      if (r.selectable && tabMatches(r)) out.push(i);
    });
    return out;
  }

  function clampSelected() {
    const sel = selectableIndices();
    if (sel.length === 0) {
      selected = -1;
      return;
    }
    if (!sel.includes(selected)) selected = sel[0];
  }

  // Stable identity for a row. Includes icon path so same-title rows with
  // different targets (e.g. two setup.exe) never collide.
  function rowKey(r) {
    return `${r.role || ""}|${r.kind || ""}|${r.title || ""}|${r.subtitle || ""}|${r.icon || ""}|${r.url || ""}|${r.commandKind || ""}`;
  }

  function rowClassName(r, isGridView) {
    if (r.role === "clipboard_history") {
      const size = r.tileSize || "small";
      return "row clipboard-tile tile-" + size;
    }
    return "row" + (r.role === "calculator" ? " calculator" : "") + (r.role === "quick_launch" ? " quick-launch" : "") + (isGridView ? ((r.kind === "app" || r.role === "quick_launch" || r.role === "show_all_apps") ? " row-grid" : " row-list") : "");
  }

  function buildSection(key, r) {
    const li = document.createElement("li");
    li.className = "section";
    li.dataset.key = key;
    li.textContent = r.title;
    if (r.role === "status") {
      li.style.textTransform = "none";
      li.style.color = "var(--text-faint)";
    }
    return li;
  }

  // Pin/add/kind trailing node. Refreshed on reuse because pinned state can
  // change while the row identity stays the same.
  function appendTrailing(li, r, i) {
    if (r.role === "quick_launch") {
      const quickLaunchItem = quickLaunchItems.find(item => item.title === r.title);
      if (quickLaunchItem) {
        li.appendChild(createPinIcon(quickLaunchItem, i));
      }
    } else if ((r.kind === "app" || isWebResult(r)) && r.role !== "calculator") {
      li.appendChild(createAddIcon(r));
    } else if (r.kind && r.role !== "calculator") {
      const kind = document.createElement("div");
      kind.className = "kind";
      kind.textContent = r.kind;
      li.appendChild(kind);
    }
  }

  function buildRow(key, r, i, isGridView, animDelay) {
    const li = document.createElement("li");
    li.className = rowClassName(r, isGridView);
    if (animDelay) li.style.animationDelay = animDelay;
    li.setAttribute("role", "option");
    li.id = `row-${i}`;
    li.dataset.key = key;
    li.dataset.index = String(i);
    if (i === selected) {
      li.classList.add("selected");
      li.setAttribute("aria-selected", "true");
    } else {
      li.setAttribute("aria-selected", "false");
    }

    // Clipboard history tile (image or text) — clicking copies the
    // entry to the system clipboard, exactly like Enter on the row.
    if (r.role === "clipboard_history") {
      if (r.clipboardThumbnail) {
        const img = document.createElement("img");
        img.className = "tile-image";
        img.src = r.clipboardThumbnail;
        li.appendChild(img);
      } else {
        const content = document.createElement("div");
        content.className = "tile-content";
        content.textContent = r.title;
        li.appendChild(content);
      }
      li.addEventListener("click", () => {
        const idx = Number(li.dataset.index);
        setSelected(idx, false);
        post("submit", idx);
      });
      li.addEventListener("mousemove", () => setSelected(Number(li.dataset.index), false));
      return li;
    }

    if (r.role !== "calculator") {
      if (r.role === "show_all_apps") {
        const img = document.createElement("img");
        img.className = "icon";
        img.src = SHOW_ALL_APPS_ICON;
        li.appendChild(img);
      } else if (r.kind === "folder") {
        const img = document.createElement("img");
        img.className = "icon";
        img.src = folderIcon();
        li.appendChild(img);
      } else if (isWebResult(r)) {
        const img = document.createElement("img");
        img.className = "icon";
        if (r.icon) {
          img.dataset.iconPath = r.icon;
          img.src = iconCache.get(r.icon) || webIcon();
        } else {
          img.src = webIcon();
        }
        img.onerror = () => setIconFallback(img, webIcon());
        li.appendChild(img);
      } else if (r.icon && r.kind !== "action") {
        const img = document.createElement("img");
        img.className = "icon" + (r.kind === "settings" ? " glyph" : "");
        img.dataset.iconPath = r.icon; // store path for patchIcons()
        if (iconCache.has(r.icon)) {
          img.src = iconCache.get(r.icon);
        } else {
          // Cold cache: blank slot, no wrong-glyph flash. patchIcons()
          // pops the real icon in (with pop-in) once decoded.
          img.src = BLANK_ICON;
        }
        // Don't add placeholder class here — patchIcons() will set
        // src and the browser handles loading. Only onerror triggers
        // placeholder.
        img.onerror = () => { if (r.kind === "file") { img.src = filePlaceholderIcon(); } else { img.classList.add("placeholder"); } };
        li.appendChild(img);
      } else if (r.kind === "file") {
        const img = document.createElement("img");
        img.className = "icon";
        img.src = filePlaceholderIcon();
        li.appendChild(img);
      } else if (r.kind !== "action") {
        const ph = document.createElement("div");
        ph.className = "icon placeholder";
        li.appendChild(ph);
      }
      // Command rows (built-ins, uninstall, create/open file/folder) draw
      // an inline glyph instead of a decoded file icon. Web-search/URL rows
      // already got the web icon above, so only still-empty rows reach this.
      if (r.kind === "action" && !li.querySelector(":scope > .icon")) {
        const glyph = document.createElement("div");
        const svg = COMMAND_ICONS[r.commandKind] || ICON_GENERIC_COMMAND;
        glyph.className = "icon cmd-icon";
        glyph.appendChild(svg());
        li.appendChild(glyph);
      }
    }

    // Icon-less rows (calculator, command actions) get a hidden spacer so
    // the text column starts where icon rows start — otherwise mixed
    // results show text jumping between two left edges.
    if (!li.querySelector(":scope > .icon")) {
      const spacer = document.createElement("div");
      spacer.className = "icon icon-spacer";
      li.appendChild(spacer);
    }

    const text = document.createElement("div");
    text.className = "text";
    const title = document.createElement("div");
    title.className = "title";
    title.textContent = r.title;
    text.appendChild(title);
    if (r.subtitle && !r.url) {
      const sub = document.createElement("div");
      sub.className = "subtitle";
      sub.textContent = r.subtitle;
      text.appendChild(sub);
    }
    li.appendChild(text);

    appendTrailing(li, r, i);

    // Handlers read the live index + current row so reused nodes always
    // act on the row they currently render (not the one from creation).
    li.addEventListener("mousemove", () => setSelected(Number(li.dataset.index), false));
    let press = null;
    li.addEventListener("pointerdown", (event) => {
      press = event.button === 0 ? { revision: paintedRowsRevision, library: !!appLibrary } : null;
    });
    li.addEventListener("pointercancel", () => { press = null; });
    li.addEventListener("click", (event) => {
      const down = press;
      press = null;
      if (event.detail && (appLibrary || down?.library) &&
          (!down?.library || !appLibrary || down.revision !== paintedRowsRevision)) return;
      const idx = Number(li.dataset.index);
      setSelected(idx, false);
      submitRow(idx);
    });
    return li;
  }

  function submitRow(index) {
    if (!appLibrary) {
      post("submit", index);
      return;
    }
    // Never turn a stale position into a different app (edits, reflow,
    // inventory refresh or a switch back to the Quick Launch feed).
    if (searchComposing || input.value !== paintedQuery || !rows[index]?.selectable) return;
    post("resultAction", { index, revision: paintedRowsRevision, query: paintedQuery, action: "open" });
  }

  function changeAppPage(forward, revision) {
    if (!appLibrary || revision !== paintedRowsRevision ||
        searchComposing || input.value !== paintedQuery) return;
    const next = appLibrary.index + (forward ? 1 : -1);
    if (next < 0 || next >= appLibrary.pages) return;
    post(forward ? "appsNext" : "appsPrevious", revision);
    input.focus({ preventScroll: true });
  }

  for (const [button, forward] of [[$("apps-prev"), false], [$("apps-next"), true]]) {
    let revision = null;
    button.onpointerdown = e => { revision = e.button === 0 ? paintedRowsRevision : null; };
    button.onpointercancel = () => { revision = null; };
    button.onclick = e => {
      changeAppPage(forward, e.detail === 0 ? paintedRowsRevision : revision);
      revision = null;
    };
  }

  function syncAppLibrary(state) {
    appLibrary = state.appLibrary || null;
    $("app-library").classList.toggle("hidden", !appLibrary);
    tabsEl.classList.toggle("hidden", !!appLibrary);
    if (!appLibrary) return;
    if (state.rowsRevision !== paintedRowsRevision) list.scrollTop = 0;
    if (chatOpen) closeChatView(false);
    if (mediaOpen) closeMediaView();
    if (whatsNewOpen) closeWhatsNew();
    const { index, pages, total } = appLibrary;
    $("app-count").textContent = pages ? total : "";
    $("app-pages").classList.toggle("hidden", pages < 2);
    $("app-page").textContent = (index + 1) + " / " + pages;
    $("apps-prev").disabled = index === 0;
    $("apps-next").disabled = index + 1 >= pages;
    for (const button of [$("apps-prev"), $("apps-next")]) {
      button.style.opacity = button.disabled ? "0.5" : "";
      button.style.cursor = button.disabled ? "default" : "";
    }
  }

  function isResultRow(row) {
    return row.role !== "header" && row.role !== "status";
  }

  function launcherStatus(visibleRows) {
    const hasResults = rows.some(isResultRow);
    const filtered = hasResults && visibleRows === 0;
    const messages = hasResults ? [] : [...new Set([
      ...rows.filter(row => row.role === "status").map(row => row.title),
    ].map(text => (text || "").trim()).filter(Boolean))];
    const notice = messages.join("\n") || (!hasResults ? (statusEl.dataset.text || "").trim() : "");
    const bare = !hasResults && !notice;
    const text = filtered ? "Nothing in this tab" : notice;
    if (statusEl.textContent !== text) statusEl.textContent = text;
    statusEl.classList.toggle("hidden", !text);
    bodyEl.classList.toggle("empty-tab", filtered);
    bodyEl.classList.toggle("status-only", !!notice);
    bodyEl.classList.toggle("idle", bare);
    document.documentElement.classList.toggle("bare", bare);
    return hasResults;
  }

  function showContentReady(state) {
    return rows.some(row => isResultRow(row) || (row.role === "status" && row.title?.trim()))
      || !!statusEl.dataset.text?.trim()
      || (!state.contentPending && !(state.query || "").trim());
  }

  function render() {
    clampSelected();
    currentRows = rows;
    const frag = document.createDocumentFragment();
    const isGridView = list.classList.contains("grid-view");
    let animIdx = 0;
    // Entrance stagger: animate only the very first rows shown (initial
    // show); later keystrokes render instantly. Selection-only
    // re-renders (same sig) never animate.
    const sig = rows
      .map((r) => `${r.role || ""}|${r.kind || ""}|${r.title || ""}|${r.subtitle || ""}`)
      .join(";");
    const contentChanged = sig !== lastRowSig;
    const animating = !hasAnimatedFirstShow && contentChanged;
    if (sig) hasAnimatedFirstShow = true;
    lastRowSig = sig;
    // Kill the CSS entrance animation for non-first renders — fresh nodes
    // would otherwise re-animate on every keystroke.
    list.classList.toggle("no-anim", !animating);

    // Index live nodes by key so unchanged rows are reused in place —
    // no teardown, no image re-decode, no entrance re-animation.
    const live = new Map();
    for (const li of list.children) {
      const k = li.dataset.key;
      if (k && !live.has(k)) live.set(k, li);
    }

    const usedKeys = new Set();
    const liByIndex = [];
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i];
      const key = rowKey(r);
      const isSection = r.role === "header" || r.role === "status";
      let li = null;
      if (!usedKeys.has(key)) {
        li = live.get(key) || null;
      }
      if (li) {
        // Reuse.
        usedKeys.add(key);
        live.delete(key);
        if (!isSection) {
          // Refresh only what can change: layout class, live index,
          // selection, and the trailing pin/add/kind node. Text and
          // icon are identical by key — leave them untouched.
          li.className = rowClassName(r, isGridView);
          li.dataset.index = String(i);
           li.classList.toggle("selected", i === selected);
           li.setAttribute("aria-selected", i === selected ? "true" : "false");
          const trailing = li.querySelector(".pin-icon, .add-icon, .kind");
          if (trailing) trailing.remove();
          appendTrailing(li, r, i);
        }
      } else {
        // New row.
        usedKeys.add(key);
        if (isSection) {
          li = buildSection(key, r);
        } else {
          const delay = (animating && r.role !== "status" && r.role !== "quick_launch")
            ? Math.min(animIdx++, 8) * 7 + "ms"
            : undefined;
          li = buildRow(key, r, i, isGridView, delay);
        }
      }
      frag.appendChild(li);
      liByIndex[i] = li;
    }

    // Rows that no longer exist.
    for (const li of live.values()) li.remove();

    // Atomic swap — reused nodes just move, new ones are added.
    list.replaceChildren(frag);

    // New result set → always start scrolled to the top; keeping the
    // previous query's scroll offset reads as broken rendering.
    if (contentChanged) list.scrollTop = 0;

    // Rebuild row map for O(1) selection toggles.
    rowMap = new Map();
    for (const li of list.children) {
      if (li.classList.contains("row")) rowMap.set(Number(li.dataset.index), li);
    }

    // Tab filter — hide nodes that don't belong to the active tab. Hidden
    // rows keep their original index, so hover/click/submit stay correct.
    // A section header hides when every row under it is filtered out.
    let sectionLi = null;
    let sectionVisible = false;
    let visibleRows = 0;
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i];
      const li = liByIndex[i];
      if (!li) continue;
      if (r.role === "header" || r.role === "status") {
        if (sectionLi) {
          // Tabs already name the category — no section label inside them.
          sectionLi.classList.toggle("tab-hidden", !sectionVisible || activeTab !== "all");
        }
        sectionLi = r.role === "header" ? li : null;
        sectionVisible = false;
        continue;
      }
      const vis = tabMatches(r);
      li.classList.toggle("tab-hidden", !vis);
      if (vis) {
        visibleRows++;
        sectionVisible = true;
      }
    }
    if (sectionLi) {
      sectionLi.classList.toggle("tab-hidden", !sectionVisible || activeTab !== "all");
    }

    // The swap applied the pushed selected=0, but row hover only updates
    // on mousemove — re-select whatever row sits under the stationary
    // cursor so the highlight doesn't jump to the top. Must run AFTER the
    // rowMap rebuild above, or setSelected resolves stale nodes.
    // When the pointer rests over a gap (grid gutters, headers), snap to
    // the nearest row vertically — otherwise the stale row-0 selection
    // stays visible until the mouse moves.
    if (contentChanged && lastMouseX >= 0) {
      let target = null;
      const el = document.elementFromPoint(lastMouseX, lastMouseY);
      const hovered = el && el.closest ? el.closest(".row") : null;
      if (hovered) {
        target = Number(hovered.dataset.index);
      } else {
        const lr = list.getBoundingClientRect();
        if (lastMouseY >= lr.top && lastMouseY <= lr.bottom) {
          let bestLi = null;
          let bestDy = Infinity;
          for (const li of list.children) {
            if (!li.classList.contains("row")) continue;
            const r = li.getBoundingClientRect();
            if (r.height === 0) continue;
            const dy = Math.abs(r.top + r.height / 2 - lastMouseY);
            if (dy < bestDy) {
              bestDy = dy;
              bestLi = li;
            }
          }
          if (bestLi) target = Number(bestLi.dataset.index);
        }
      }
      if (target !== null && target !== selected) setSelected(target, false);
    }

    const hasRows = launcherStatus(visibleRows);
    // Grid and bento views need the whole width; the preview column is
    // list-results only.
    bodyEl.classList.toggle(
      "no-preview",
      list.classList.contains("grid-view") || list.classList.contains("bento-view")
    );
    // Footer hints only with regular results — hidden in the idle
    // window and in the quick-launch (pinned items) view.
    const qlOnly =
      hasRows && rows.every((r) => r.role === "quick_launch" || r.role === "header" || r.role === "status");
    footerEl.classList.toggle("idle", hasRows && !qlOnly);
    footerEl.classList.toggle("ql", hasRows && qlOnly);
    footerEl.classList.toggle(
      "list-results",
      hasRows && !qlOnly && !list.classList.contains("grid-view") && !list.classList.contains("bento-view")
    );
    list.classList.toggle(
      "list-results",
      hasRows && !qlOnly && !list.classList.contains("grid-view") && !list.classList.contains("bento-view")
    );
    list.classList.toggle(
      "grid-results",
      hasRows && !qlOnly && list.classList.contains("grid-view") && !list.classList.contains("bento-view")
    );

    // Menu tied to a hidden area must close (its trigger vanished).
    if (!hasRows) topPower.closeMenu();

    measure();
  }

  function renderQuickLaunchPins() {
    const pinnedItems = quickLaunchItems.filter((item) => item.pinned && item.path);
    const key = JSON.stringify(pinnedItems.map((item) => [item.title, item.path, item.icon]));
    if (key === quickLaunchPinsKey) return;
    quickLaunchPinsKey = key;

    const frag = document.createDocumentFragment();
    // Typing pushes state that can rebuild the pins row; keep the scroll
    // position from the previous build instead of resetting to pin #1.
    const prevScroll = quickLaunchPins.scrollLeft;
    pinnedItems.forEach((item) => {
      const button = document.createElement("button");
      button.type = "button";
      button.dataset.tip = item.title;
      button.setAttribute("aria-label", `Launch ${item.title}`);

      const img = document.createElement("img");
      img.className = "icon";
      img.alt = "";
      if (item.icon) {
        img.dataset.iconPath = item.icon;
        img.src = iconCache.get(item.icon) || BLANK_ICON;
      } else {
        img.src = placeholderIcon();
      }
      img.onerror = () => setIconFallback(img, placeholderIcon());
      button.appendChild(img);
      button.addEventListener("click", (e) => {
        e.stopPropagation();
        e.preventDefault();
        post("launchQuickLaunch", item.path);
        input.focus();
      });
      frag.appendChild(button);
    });
    quickLaunchPins.replaceChildren(frag);
    quickLaunchPins.scrollLeft = prevScroll;
    quickLaunchPins.hidden = pinnedItems.length === 0;
    quickLaunchWrap.hidden = pinnedItems.length === 0;
    requestAnimationFrame(() => { sizePinViewport(); updatePinNav(); });
  }

  // Arrows live beside the scroll row (static slots), so pins never render
  // under them. Affordance for wheel-scroll; no cap on pin count.
  const PIN_NAV_STEP = 3 * 38; // three 36px pin slots plus gap

  const pinNavLeft = $("pin-nav-left");
  const pinNavRight = $("pin-nav-right");
  for (const [btn, dir] of [[pinNavLeft, -1], [pinNavRight, 1]]) {
    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      e.preventDefault();
      quickLaunchPins.scrollBy({ left: dir * PIN_NAV_STEP, behavior: "smooth" });
      input.focus();
    });
  }
  function updatePinNav() {
    const overflow = quickLaunchPins.scrollWidth > quickLaunchPins.clientWidth + 1;
    const max = quickLaunchPins.scrollWidth - quickLaunchPins.clientWidth;
    pinNavLeft.hidden = pinNavRight.hidden = !overflow;
    // Arrow stays in its reserved slot; only the side with content left is active.
    pinNavLeft.classList.toggle("active", overflow && quickLaunchPins.scrollLeft > 1);
    pinNavRight.classList.toggle("active", overflow && quickLaunchPins.scrollLeft < max - 1);
  }

  // Size the pins viewport to whole 38px pin pitches (36px icon + 2px gap),
  // so no pin is ever partially clipped at the viewport edge beside the
  // reserved arrow slots. The wrapper keeps the 40% cap of the top row.
  // Re-measure runs whenever the bar reflows (idle vs typing width), so
  // re-anchor to the same first visible pin instead of letting the browser
  // clamp scrollLeft against the new max.
  function sizePinViewport() {
    const prevFirst = Math.round(quickLaunchPins.scrollLeft / 38);
    quickLaunchPins.style.width = "";
    // Hidden or compact-view off: nothing to size; pin state resets.
    if (quickLaunchWrap.hidden || quickLaunchWrap.offsetParent === null) return;
    const n = quickLaunchPins.childElementCount;
    if (!n) return;
    const natural = 38 * n - 2;
    if (quickLaunchWrap.clientWidth >= natural + 36) return; // fits, no overflow
    const row = quickLaunchWrap.parentElement;
    const rowStyle = getComputedStyle(row);
    const rowInner = row.clientWidth
      - parseFloat(rowStyle.paddingLeft) - parseFloat(rowStyle.paddingRight);
    const viewportMax = rowInner * 0.4 - 36; // minus the two reserved arrow slots
    const wholePins = Math.max(1, Math.floor((viewportMax + 2) / 38));
    quickLaunchPins.style.width = (Math.min(38 * wholePins - 2, natural)) + "px";
    const maxScroll = quickLaunchPins.scrollWidth - quickLaunchPins.clientWidth;
    const reanchored = Math.min(Math.max(prevFirst * 38, 0), maxScroll);
    if (quickLaunchPins.scrollLeft !== reanchored) {
      quickLaunchPins.scrollLeft = reanchored;
    }
    requestAnimationFrame(updatePinNav);
  }




  function syncTabButtons() {
    for (const btn of tabsEl.children) {
      const on = btn.dataset.tab === activeTab;
      btn.classList.toggle("active", on);
      btn.setAttribute("aria-selected", on ? "true" : "false");
    }
  }

  function setActiveTab(tab) {
    if (!tab || tab === activeTab) return;
    activeTab = tab;
    syncTabButtons();
    clampSelected();
    render();
    if (selected >= 0) post("select", selected);
    // Typing must keep working — the tab click must not steal the caret.
    input.focus({ preventScroll: true });
  }

  tabsEl.addEventListener("click", (e) => {
    const btn = e.target.closest(".tab");
    if (btn) setActiveTab(btn.dataset.tab);
  });

  function setSelected(i, scroll) {
    if (i === selected) {
      if (scroll) scrollToSelected();
      return;
    }
    selected = i;
    for (const row of rowMap.values()) {
      row.classList.remove("selected");
      row.setAttribute("aria-selected", "false");
    }
    const nextEl = rowMap.get(selected);
    if (nextEl) {
      nextEl.classList.add("selected");
      nextEl.setAttribute("aria-selected", "true");
      list.setAttribute("aria-activedescendant", nextEl.id || `row-${nextEl.dataset.index}`);
      if (!nextEl.id) nextEl.id = `row-${nextEl.dataset.index}`;
    } else {
      list.removeAttribute("aria-activedescendant");
    }
    if (scroll) scrollToSelected();
    if (selected >= 0) post("select", selected);
  }

  // Helper: set scrollTop but bypass CSS scroll-behavior (smooth)
  // so the reset is instant, while user-initiated scrolls stay smooth.
  function scrollToInstant(y) {
    const prev = list.style.scrollBehavior;
    list.style.scrollBehavior = "auto";
    list.scrollTop = y;
    // Restore after a microtask — the scroll has already been applied.
    requestAnimationFrame(() => { list.style.scrollBehavior = prev; });
  }

  function scrollToSelected() {
    const el = rowMap.get(selected);
    if (!el) return;
    const top = el.offsetTop;
    const bot = top + el.offsetHeight;
    if (top < list.scrollTop || bot > list.scrollTop + list.clientHeight) {
      el.scrollIntoView({ block: "nearest" });
    }
  }

  function moveSelection(delta) {
    const sel = selectableIndices();
    if (sel.length === 0) return;
    let pos = sel.indexOf(selected);
    if (pos === -1) pos = 0;
    else pos = Math.min(sel.length - 1, Math.max(0, pos + delta));
    setSelected(sel[pos], true);
  }

  // Grid row grouping + current-position search (shared by vertical and
  // horizontal grid navigation).  Returns { rows, cr, cc } where rows
  // is an array of selectable-index arrays grouped by offsetTop, cr/cc
  // is the current selection's row/column, or null if not found.
  function gridRowsAndPos() {
    const sel = selectableIndices();
    if (sel.length === 0) return null;
    const gridRows = [];
    const placed = new Set();
    for (const idx of sel) {
      if (placed.has(idx)) continue;
      const el = rowMap.get(idx);
      if (!el) continue;
      const baseTop = el.offsetTop;
      const row = [];
      for (const otherIdx of sel) {
        if (placed.has(otherIdx)) continue;
        const otherEl = rowMap.get(otherIdx);
        if (otherEl && otherEl.offsetTop === baseTop) {
          row.push(otherIdx);
          placed.add(otherIdx);
        }
      }
      if (row.length > 0) gridRows.push(row);
    }
    let cr = -1, cc = -1;
    for (let r = 0; r < gridRows.length; r++) {
      const c = gridRows[r].indexOf(selected);
      if (c !== -1) { cr = r; cc = c; break; }
    }
    if (cr === -1) return null;
    return { rows: gridRows, cr, cc };
  }

  // Grid-aware navigation: vertical (dy) and horizontal (dx).
  // Horizontal uses row-wrapping: right past end → next row first col,
  // left before start → prev row last col. Stops at grid edges (no wrap-around).
  function moveSelectionGrid(dx, dy) {
    const info = gridRowsAndPos();
    if (!info) return;
    const { rows, cr, cc } = info;
    let tr = cr, tc = cc;
    if (dy !== 0) {
      tr = cr + dy;
      if (tr < 0 || tr >= rows.length) return;
      tc = Math.min(cc, rows[tr].length - 1);
    } else if (dx !== 0) {
      tc = cc + dx;
      if (dx > 0 && tc >= rows[cr].length) {
        tr = cr + 1;
        if (tr >= rows.length) return;
        tc = 0;
      } else if (dx < 0 && tc < 0) {
        tr = cr - 1;
        if (tr < 0) return;
        tc = rows[tr].length - 1;
      }
    }
    setSelected(rows[tr][tc], true);
  }

  // Grid-aware vertical navigation: jump to same column in prev/next row.
  function moveSelectionGridDown(dy) {
    moveSelectionGrid(0, dy);
  }

  // ── icon patching ─────────────────────────────────────────
  // Called after icon data arrives. Updates <img> elements from cache.
  // Does NOT skip placeholder elements — on cold cache, render() creates
  // icons without src, and patchIcons() must update them all.
  //
  // No pop-in animation here: assigning src to a data: URI decodes
  // synchronously, so the new pixels are already in place when the
  // swap is batched in a single rAF below. The old per-batch
  // `nexIconIn` restart (opacity 0 → 1) made every cold icon visibly
  // blink — twice when head + tail arrived as separate pushes.
  function patchIcons() {
    const pending = [];
    const iconImages = document.querySelectorAll("#list img.icon, #quick-launch-pins img.icon");
    for (const img of iconImages) {
      if (img.src === folderIcon()) continue;
      const path = img.dataset.iconPath;
      if (path && iconCache.has(path)) {
        const dataUri = iconCache.get(path);
        if (img.src !== dataUri) pending.push([img, dataUri]);
      }
    }
    if (!pending.length) return;
    const apply = () => {
      for (const [img, dataUri] of pending) {
        if (img.isConnected && img.src !== dataUri) img.src = dataUri;
      }
    };
    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(apply);
    } else {
      apply();
    }
  }

  // ── command mode ───────────────────────────────────────────
  function updateSearchIcon() {
    searchIcon.style.opacity = "0";
    setTimeout(() => {
      if (inCommandMode) {
        // stroke="none" is required: #search-icon carries fill:none +
        // stroke-width 2, which would outline-draw the @ glyph and make
        // it look thick/squashed.
        searchIcon.innerHTML =
          '<text x="12" y="10" font-size="20" font-weight="400" fill="var(--text-faint)" stroke="none" text-anchor="middle" dominant-baseline="central" font-family="InterVariable, Inter, system-ui, -apple-system, sans-serif">@</text>';
      } else {
        searchIcon.innerHTML =
          '<circle cx="11" cy="11" r="7" fill="none" stroke="var(--text-faint)" stroke-width="2" stroke-linecap="round"></circle><line x1="21" y1="21" x2="16.65" y2="16.65" stroke="var(--text-faint)" stroke-width="2" stroke-linecap="round"></line>';
      }
      searchIcon.style.opacity = "1";
    }, 130);
  }

  // Measure text width using a reusable canvas context.
  const _measureCanvas = document.createElement("canvas");
  const _measureCtx = _measureCanvas.getContext("2d");
  function measureTextWidth(text) {
    const cs = getComputedStyle(input);
    _measureCtx.font = cs.fontWeight + " " + cs.fontSize + " " + cs.fontFamily;
    return _measureCtx.measureText(text).width;
  }

  // ── command autofill (dim remainder + Tab completion) ──────
  function commandSuffix(typed, title) {
    return typed.length < title.length &&
      title.slice(0, typed.length).toLowerCase() === typed.toLowerCase()
      ? title.slice(typed.length)
      : "";
  }

  function currentCommandSuffix() {
    if (!inCommandMode || searchComposing || document.activeElement !== input ||
        input.selectionStart !== input.value.length || input.selectionEnd !== input.value.length ||
        completionQuery !== "@" + input.value) return "";
    return commandSuffix(input.value, completion);
  }

  function renderCompletion() {
    const suffix = currentCommandSuffix();
    completionEl.textContent = suffix;
    if (!suffix) {
      input.placeholder = inCommandMode
        ? "Type a command…"
        : pushedPlaceholder || "Type to search, Tab to chat";
      return;
    }
    // The suffix follows the input's horizontal scroll on the same baseline.
    completionEl.style.left = measureTextWidth(input.value) + "px";
    completionEl.style.transform = `translateX(${-input.scrollLeft}px)`;
    input.placeholder = "";
  }

  function postSearchImmediately(query) {
    clearTimeout(debounce);
    completion = "";
    completionQuery = "";
    queryEcho = input.value;
    lastQuerySent = query;
    post("query", query);
    renderCompletion();
  }

  function tryCompleteCommand() {
    const suffix = currentCommandSuffix();
    if (!suffix) return false;
    const end = input.value.length;
    input.setRangeText(suffix, end, end, "end");
    postSearchImmediately("@" + input.value);
    return true;
  }

  // ── height measurement + painted notification ──
  // Sends resize IPC on first content paint so Rust expands the window
  // to match the panel's content height. The panel is already rendered
  // at full height (clipped by overflow:hidden) — no DWM acrylic flash.
  // The first measurement (idle, ~109px) records the height but does NOT
  // send resize — only the transition to real content triggers expansion.
  // All resizes post immediate:true (host applies synchronously); the
  // host keeps the WebView viewport oversized so reveals are pre-painted
  // and shrinks just clip. lastH dedupes repeated measurements.
  let lastH = 0;
  // One pending window-size request for the whole page. A view transition asks
  // twice - the closing view measures before the next surface has laid out,
  // which reads as the 60px clamp floor - and applying both made the window
  // drop to a sliver for a frame before settling. A newer request supersedes
  // an older one, and a closing view waits an extra frame so it measures the
  // layout it is actually leaving the window at.
  let resizeRaf = 0;
  let needsPainted = false;
  let activeShowId = 0;
  let glassWaitingForShow = false;
  let showContentPainted = false;
  let showRecvAt = 0;
  let paintedRafAt = 0;
  function sendPaintedAck() {
    if (!showContentPainted || glassWaitingForShow || activeShowId === 0) return;
    const now = performance.now();
    post("painted", {
      showId: activeShowId,
      glassNative: document.documentElement.classList.contains("glass-native"),
      sinceRecvMs: showRecvAt > 0 ? Math.round(now - showRecvAt) : 0,
      paintedGapMs: paintedRafAt > 0 ? Math.round(now - paintedRafAt) : 0,
    });
  }
  function noteContentPainted() {
    showContentPainted = true;
    sendPaintedAck();
  }
  function schedulePaintedAck() {
    const showId = activeShowId;
    requestAnimationFrame(() => requestAnimationFrame(() => {
      paintedRafAt = performance.now();
      if (showId === activeShowId) sendPaintedAck();
    }));
  }
  // Holds the post-show reveal until first content paints (or 500ms),
  // so the window never flashes its idle mid-state before results land.
  let showRevealTimer = 0;
  function fireShowReveal() {
    if (!pendingShow) return;
    pendingShow = false;
    window.clearTimeout(showRevealTimer);
    showRevealTimer = 0;
    needsPainted = true;
    measure();
  }
  function measure() {
    const h = Math.ceil(panel.getBoundingClientRect().height);
    // A view transition already has a resize queued. Between the two layouts
    // the panel genuinely sits at the clamp floor, and posting that makes the
    // window collapse to a sliver for a frame before the transition's own
    // resize lands — the jump that made the second Tab press look different
    // from the first. The queued request owns the height until it has landed.
    if (resizeRaf) {
      if (needsPainted) {
        needsPainted = false;
        requestAnimationFrame(() => { scrollToInstant(0); noteContentPainted(); });
      }
      return;
    }
    // Shrink path: apply immediately. The WebView viewport is pinned at
    // max height (host keeps it oversized), so shrinking just clips
    // already-rasterized content — no blank region, no acrylic gap.
    if (h > 0 && h < lastH) {
      lastH = h;
      post("resize", { v: h, immediate: true, src: "measure-shrink" });
      if (needsPainted) {
        needsPainted = false;
        requestAnimationFrame(() => { scrollToInstant(0); noteContentPainted(); });
      }
      return;
    }
    // Grow / equal path: defer two frames so newly rendered rows are
    // painted before the window reveals them.
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        const h = Math.ceil(panel.getBoundingClientRect().height);
        if (h > 0 && h !== lastH) {
          lastH = h;
          post("resize", { v: h, immediate: true, src: "measure-grow" });
        }
        if (needsPainted) {
          needsPainted = false;
          scrollToInstant(0); // fresh show = fresh scroll, after paint
          noteContentPainted();
        }
      });
    });
  }

  // ── delayed hover hints ────────────────────────────────────
  // [data-tip] shows a custom hint after TIP_DELAY_MS; optional
  // [data-shortcut] renders a kbd chip beside the label. Static
  // [title] attributes migrate here so every hint shares one look.
  // Long enough that sweeping across the toolbar doesn't trail popups.
  const TIP_DELAY_MS = 450;
  for (const el of document.querySelectorAll("[title]")) {
    el.dataset.tip = el.title;
    el.removeAttribute("title");
  }
  let tipEl = null;
  let tipTimer = 0;
  let tipsArmed = true;
  let tipsArmTimer = 0;
  function hideTip() {
    window.clearTimeout(tipTimer);
    tipTimer = 0;
    if (tipEl) {
      tipEl.remove();
      tipEl = null;
    }
  }
  // Compact view is a bar of icons with no room beside them: the panel is a
  // little taller than a hint, so a tip can only be clamped over the control it
  // describes or pressed against the window edge. Neither is a hint. Nothing
  // here is undiscoverable without it either - every compact control carries
  // its own glyph and an aria-label.
  function tipsOff() {
    return document.documentElement.classList.contains("compact-view");
  }
  function showTip(target) {
    if (tipsOff()) return;
    hideTip();
    tipEl = document.createElement("div");
    tipEl.className = "nex-tip";
    tipEl.textContent = target.dataset.tip || "";
    const shortcut = target.dataset.shortcut;
    if (shortcut) {
      const chip = document.createElement("span");
      chip.className = "kbd";
      chip.textContent = shortcut;
      tipEl.append(" ", chip);
    }
    document.body.appendChild(tipEl);
    const targetRect = target.getBoundingClientRect();
    const tipRect = tipEl.getBoundingClientRect();
    const x = Math.max(8, Math.min(
      targetRect.left + targetRect.width / 2 - tipRect.width / 2,
      window.innerWidth - tipRect.width - 8,
    ));
    let y = targetRect.top - tipRect.height - 6;
    if (y < 4) y = targetRect.bottom + 6;
    // Short panels (compact view) can't fit the tip on either side: clamp
    // inside the viewport so the hint never gets clipped by the window edge.
    y = Math.min(Math.max(y, 4), window.innerHeight - tipRect.height - 4);
    tipEl.style.left = `${x}px`;
    tipEl.style.top = `${y}px`;
  }
  document.addEventListener("mouseover", (event) => {
    if (!tipsArmed || tipsOff()) return;
    const target = event.target && event.target.closest ? event.target.closest("[data-tip]") : null;
    if (!target || target.disabled) return;
    window.clearTimeout(tipTimer);
    tipTimer = window.setTimeout(() => showTip(target), TIP_DELAY_MS);
  });
  document.addEventListener("mouseout", (event) => {
    const from = event.target && event.target.closest ? event.target.closest("[data-tip]") : null;
    if (!from) return;
    // Moving between children of the same control is not a leave.
    if (event.relatedTarget && from.contains(event.relatedTarget)) return;
    hideTip();
  });
  document.addEventListener("scroll", hideTip, true);

  // Register before the launcher's Escape handler. Closing a menu must not
  // also dismiss the launcher or dispatch Enter to the hovered result.
  let menuConsumedKey = null;
  window.addEventListener("keydown", (e) => {
    if (!e.repeat) menuConsumedKey = null;
    if (e.repeat && menuConsumedKey === e.key && !e.isComposing &&
        !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault();
      e.stopImmediatePropagation();
      return;
    }
    if (!ctxTarget) return;
    if (e.isComposing || e.keyCode === 229 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) {
      hideContextMenu();
      return;
    }
    if (e.key === "Escape" || e.key === "Tab") {
      menuConsumedKey = e.key;
      e.preventDefault();
      e.stopImmediatePropagation();
      hideContextMenu();
      input.focus();
    } else if (["ArrowDown", "ArrowUp", "Enter", " "].includes(e.key)) {
      e.preventDefault();
      e.stopImmediatePropagation();
      const buttons = [...contextMenu.querySelectorAll("button:not(.hidden)")];
      if (!buttons.length) return;
      const current = buttons.indexOf(document.activeElement);
      if (e.key === "Enter" || e.key === " ") {
        if (current >= 0 && !e.repeat) {
          menuConsumedKey = e.key;
          buttons[current].click();
        }
      } else {
        const next = current < 0 ? (e.key === "ArrowDown" ? 0 : buttons.length - 1)
          : (current + (e.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
        buttons[next].focus();
      }
    } else {
      hideContextMenu();
      input.focus();
    }
  }, true);

  // ── keyboard ─────────────────────────────────────────────
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.isComposing || e.keyCode === 229 || searchComposing) return;
      if (e.key === "Tab" && (e.shiftKey || e.altKey || e.ctrlKey || e.metaKey)) return;
      if (chatOpen) {
        if (e.key === "Escape") {
          e.preventDefault();
          closeChatView(true);
          return;
        }
        if (e.key === "Tab") {
          e.preventDefault();
          // Second press of the cycle: Chat, then Media when something is
          // playing. Escape still closes either one back to the box.
          if (mediaState && mediaState.active) {
            closeChatView(false);
            openMediaView();
            return;
          }
          closeChatView(false);
          input.focus();
          return;
        }
        if (e.target === chatInput && e.key === "Enter" && !e.shiftKey && !e.isComposing) {
          e.preventDefault();
          sendChatMessage();
        }
        return;
      }
      // Media view open: transport keys act on playback; typing
      // returns to search (the key lands in the refocused input).
      if (mediaOpen && !e.ctrlKey && !e.altKey && !e.metaKey) {
        if (e.key === "Tab") {
          e.preventDefault();
          // Third press closes the cycle: Media back to the box.
          closeMediaView();
          input.focus();
          return;
        }
        if (e.key === " ") {
          e.preventDefault();
          post("mediaToggle");
          return;
        }
        if (e.key === "ArrowLeft") {
          e.preventDefault();
          post("mediaPrev");
          return;
        }
        if (e.key === "ArrowRight") {
          e.preventDefault();
          post("mediaNext");
          return;
        }
        if (e.key === "ArrowUp" || e.key === "ArrowDown") {
          e.preventDefault();
          nudgeVolume(e.key === "ArrowUp" ? 5 : -5);
          return;
        }
        if (e.key.length === 1) {
          closeMediaView();
          input.focus();
          return;
        }
      }
      // What's New open: typing returns to search (the key lands in the
      // refocused input), like the media view above.
      if (whatsNewOpen && !e.ctrlKey && !e.altKey && !e.metaKey && e.key.length === 1) {
        closeWhatsNew();
        input.focus();
        return;
      }
      // ── command mode: `@` to enter (legacy `>` still accepted),
      // backspace-on-empty to exit ──
      // Only replace an empty or fully selected query. An @ typed in an
      // address, or > typed inside another query, is ordinary text.
      if (appLibrary && (e.key === "PageUp" || e.key === "PageDown") &&
          !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey) {
        e.preventDefault();
        changeAppPage(e.key === "PageDown", paintedRowsRevision);
        return;
      }
      if (!appLibrary && (e.key === "@" || e.key === ">") && !inCommandMode &&
          document.activeElement === input && !e.altKey && !e.ctrlKey && !e.metaKey &&
          input.selectionStart === 0 && input.selectionEnd === input.value.length) {
        e.preventDefault();
        inCommandMode = true;
        input.value = "";
        updateSearchIcon();
        postSearchImmediately("@");
        return;
      }
      if (e.key === "Backspace" && inCommandMode && input.value === "") {
        e.preventDefault();
        inCommandMode = false;
        updateSearchIcon();
        postSearchImmediately("");
        return;
      }

      if (e.key === "ArrowDown" || (e.ctrlKey && (e.key === "j" || e.key === "J"))) {
        e.preventDefault();
        document.body.classList.add("keyboard-nav");
        if (list.classList.contains("grid-view") || list.classList.contains("bento-view")) {
          moveSelectionGridDown(1);
        } else {
          moveSelection(1);
        }
      } else if (e.key === "ArrowUp" || (e.ctrlKey && (e.key === "k" || e.key === "K"))) {
        e.preventDefault();
        document.body.classList.add("keyboard-nav");
        if (list.classList.contains("grid-view") || list.classList.contains("bento-view")) {
          moveSelectionGridDown(-1);
        } else {
          moveSelection(-1);
        }
      } else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        document.body.classList.add("keyboard-nav");
        if (list.classList.contains("grid-view") || list.classList.contains("bento-view")) {
          moveSelectionGrid(e.key === "ArrowLeft" ? -1 : 1, 0);
        }
      } else if (e.key === "Enter") {
        e.preventDefault();
        if (appLibrary && e.target.closest?.("#app-pages")) {
          e.target.click();
          return;
        }
        if (selected >= 0) submitRow(selected);
      } else if (e.key === "Tab") {
        if (appLibrary) return;
        // Dedicated views open: Tab closes them and returns to search.
        if (mediaOpen) {
          e.preventDefault();
          closeMediaView();
          input.focus();
          return;
        }
        if (whatsNewOpen) {
          e.preventDefault();
          closeWhatsNew();
          return;
        }
        if (tryCompleteCommand()) {
          e.preventDefault();
          return;
        }
        // Tab opens Chat first, Media second. Media used to come first, which
        // made the view people reach for most the second press; the order now
        // follows how the panel is actually used.
        e.preventDefault();
        openChatView(false);
        return;
      } else if (e.key === "Escape") {
        // Dedicated views open: Escape closes them locally, overlay stays.
        if (mediaOpen) {
          e.preventDefault();
          closeMediaView();
          input.focus();
          return;
        }
        if (whatsNewOpen) {
          e.preventDefault();
          closeWhatsNew();
          return;
        }
        if (topPower.hasConfirm()) {
          topPower.closeConfirm();
          input.focus();
          return;
        }
        if (topPower.isOpen()) {
          topPower.closeMenu();
          return;
        }
        e.preventDefault();
        post("escape");
      } else if (e.key === "Home" && e.ctrlKey) {
        e.preventDefault();
        const sel = selectableIndices();
        if (sel.length) setSelected(sel[0], true);
      } else if (e.key === "End" && e.ctrlKey) {
        e.preventDefault();
        const sel = selectableIndices();
        if (sel.length) setSelected(sel[sel.length - 1], true);
      }
    },
    true
  );

  // Any keyboard interaction abandons the row context menu. This covers
  // navigation and command-mode keys before they produce an input event.
  window.addEventListener("keydown", (e) => {
    if (e.key && e.key.length === 1) lastKeydownAt = Date.now();
    if (!contextMenu.classList.contains("hidden") && e.key !== "Escape") {
      hideContextMenu();
    }
  }, true);

  // ── query input (adaptive debounce) ──────────────────────
  // First char of each typing burst fires immediately (0ms).
  // Subsequent rapid chars coalesce at 40ms so SearchWorker
  // drains stale requests from its mpsc channel.
  let debounce = null;
  let lastInputTime = 0;
  // Wall-clock stamp of the last printable keydown. Sent with each query so the
  // host can tell a slow WebView paint (key pressed, input event late) from a
  // slow search. Epoch ms, so it compares directly against the host clock.
  let lastKeydownAt = 0;
  function handleSearchInput(event) {
    if (searchComposing || event.isComposing) return;
    if (!contextMenu.classList.contains("hidden")) hideContextMenu();
    let raw = input.value;
    // In command mode the `@` prefix is kept out of the display
    // input — keydown handles enter/exit, `input` just sends
    // the text content (paste / IME also land here).
    if (!appLibrary && !inCommandMode && (raw.startsWith("@") || raw.startsWith(">"))) {
      const caret = Math.max(0, input.selectionStart - 1);
      inCommandMode = true;
      raw = raw.slice(1);
      input.value = raw;
      input.setSelectionRange(caret, caret);
      updateSearchIcon();
    }
    const query = inCommandMode ? "@" + raw : raw;
    if (query !== lastQuerySent) {
      completion = "";
      completionQuery = "";
    }
    renderCompletion();
    if (raw === queryEcho && query === lastQuerySent) return;
    lastQuerySent = query;

    const now = performance.now();
    // Clearing the input is never coalesced: the panel collapses back to
    // the bare bar as soon as the empty query reaches the host.
    const delay = (query === "" || now - lastInputTime > 300) ? 0 : 40;
    lastInputTime = now;
    clearTimeout(debounce);
    debounce = setTimeout(() => {
      const at = Date.now();
      // A stale keydown (paste, or a key from a previous burst) would make
      // `keydown_to_input_ms` meaningless, so only report a recent one.
      const keyAt = at - lastKeydownAt <= 1000 ? lastKeydownAt : at;
      try {
        window.ipc.postMessage(JSON.stringify({ t: "query", v: query, at, key_at: keyAt }));
      } catch (_) {}
    }, delay);
  }
  input.addEventListener("input", handleSearchInput);
  input.addEventListener("compositionstart", () => {
    searchComposing = true;
    completion = "";
    completionQuery = "";
    renderCompletion();
  });
  input.addEventListener("compositionend", (event) => {
    searchComposing = false;
    handleSearchInput(event);
  });
  // Focus-race safety net. The panel can be revealed a frame before the
  // query input owns keyboard focus, which silently dropped the first typed
  // character (compact view: "first key does nothing"). If a printable key
  // arrives while no control owns focus, route it into the input instead of
  // losing it. Only the empty-activeElement case is claimed, so chat input,
  // completion, and other controls keep their own handling.
  window.addEventListener("keydown", (event) => {
    if (document.activeElement && document.activeElement !== document.body) return;
    if (event.ctrlKey || event.altKey || event.metaKey || event.isComposing) return;
    if (event.key.length !== 1) return;
    event.preventDefault();
    input.focus({ preventScroll: true });
    const end = input.value.length;
    input.setSelectionRange(end, end);
    input.value += event.key;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }, true);
  // The dim completion suffix must track the input's horizontal scroll
  // (selection drag / arrow keys scroll long queries).
  input.addEventListener("scroll", renderCompletion, { passive: true });
  input.addEventListener("selectionchange", renderCompletion);
  input.addEventListener("focus", renderCompletion);
  input.addEventListener("blur", renderCompletion);

  // ── power panel (circle row) ────────────────────────────────
  // Factory wires one power button + in-flow panel with menu row +
  // confirm row. The panel lives in the document flow so measure()
  // grows/shrinks the overlay window with it.
  function makePowerUi(btn, panel, menu, confirm, title, yes) {
    let open = false;
    let confirmAction = null; // "shutdown" | "restart" | "signout" | null
    const api = {
      closeMenu() {
        open = false;
        menu.classList.add("hidden");
        btn.classList.remove("open");
        panel.closest("#panel").classList.remove("power-menu-open");
        if (!confirmAction) panel.classList.add("hidden");
        input.focus();
        measure();
      },
      closeConfirm() {
        if (!confirmAction) return;
        confirmAction = null;
        confirm.classList.add("hidden");
        if (open) menu.classList.remove("hidden");
        else panel.classList.add("hidden");
        measure();
      },
      isOpen() { return open; },
      hasConfirm() { return confirmAction !== null; },
      isConfirmTarget(el) { return confirm.contains(el); },
      isMenuTarget(el) { return btn.contains(el) || panel.contains(el); },
    };

    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      if (api.hasConfirm()) {
        // Confirm panel is showing — the power icon dismisses it.
        api.closeConfirm();
        input.focus();
        return;
      }
      open = !open;
      panel.closest("#panel").classList.toggle("power-menu-open", open);
      panel.classList.toggle("hidden", !open);
      menu.classList.toggle("hidden", !open);
      btn.classList.toggle("open", open);
      measure();
    });

    menu.addEventListener("click", (e) => {
      if (!open || confirmAction || e.detail > 1) return;
      const b = e.target.closest("button");
      if (!b) return;
      const action = b.dataset.power;
      if (!action) return;
      // Back button — close the menu and return to the overlay.
      if (action === "back") {
        e.stopPropagation();
        api.closeMenu();
        return;
      }
      // Destructive actions need an in-overlay confirm panel first.
      if (action === "shutdown" || action === "restart" || action === "signout") {
        e.stopPropagation(); // keep this click from closing the panel we're about to open
        confirmAction = action;
        menu.classList.add("hidden");
        const label = action === "shutdown" ? "Shut down" : action === "signout" ? "Log out" : "Restart";
        title.textContent = label + " now?";
        yes.querySelector("span").textContent = label;
        confirm.classList.remove("hidden");
        measure();
        return;
      }
      post("powerAction", action);
      api.closeMenu();
    });

    confirm.addEventListener("click", (e) => {
      if (!open || !confirmAction || e.detail > 1) return;
      const b = e.target.closest("button");
      if (!b) return;
      if (b.dataset.confirm === "yes") {
        const action = confirmAction;
        api.closeConfirm();
        api.closeMenu();
        post("powerAction", action);
      } else {
        api.closeConfirm();
        input.focus();
      }
    });

    return api;
  }

  const topPower = makePowerUi(powerBtnTop, powerPanelTop, powerMenuTop, powerConfirmTop, powerConfirmTitleTop, powerConfirmYesTop);

  // Close the panel / confirm when clicking anywhere outside
  document.addEventListener("click", (e) => {
    if (topPower.hasConfirm() && !topPower.isConfirmTarget(e.target)) topPower.closeConfirm();
    if (topPower.isOpen() && !topPower.isMenuTarget(e.target)) topPower.closeMenu();
  });

  // ── context menu ──────────────────────────────────────────
  let ctxTarget = null; // index, query and revision from the same painted snapshot

  function isWebResult(row) {
    const target = row.url || row.filePath || row.icon || row.subtitle || "";
    return /^(https?:\/\/|ms-settings:|sysdm\.cpl$)/i.test(target)
      && (row.kind === "action" || row.kind === "bookmark" || row.role === "quick_launch");
  }

  function itemTarget(row) {
    if (row.role === "quick_launch" && /^(ms-settings:|sysdm\.cpl$)/i.test(row.subtitle || "")) {
      return row.subtitle;
    }
    return row.url || row.filePath || row.icon || row.subtitle || "";
  }

  function captureResultAction(index, row, revision, query) {
    if (!row || !Array.isArray(row.contextActions) || !row.contextActions.length ||
        !Number.isSafeInteger(revision) || revision < 0 || !Number.isSafeInteger(index) || index < 0) {
      return null;
    }
    return { index, revision, query, uninstallRevision: row.uninstallRevision };
  }

  // Capture before Chromium can open its native menu. The index is the
  // original (unfiltered) row index even when the visible layout is a grid.
  document.addEventListener("contextmenu", (e) => {
    const node = e.target.closest?.(".row");
    if (!node) return;
    e.preventDefault();
    e.stopPropagation();
    const index = Number(node.dataset.index);
    const row = currentRows[index];
    const target = captureResultAction(index, row, paintedRowsRevision, paintedQuery);
    hideContextMenu();
    if (!target || !menuMatchesInput(target.query)) return;
    setSelected(index, false);
    showContextMenu(e.clientX, e.clientY, row, target);
  }, true);

  // Dismiss before a row or footer control can handle the same click.
  document.addEventListener("click", (e) => {
    if (!ctxTarget || contextMenu.contains(e.target)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    hideContextMenu();
    input.focus();
  }, true);

  function showContextMenu(x, y, row, target) {
    const el = contextMenu;
    const pinned = row.contextActions.includes("pin") && isItemPinned(row.pinPath || itemTarget(row));
    ctxTarget = { ...target, actions: row.contextActions, pinned };
    el.querySelectorAll("button").forEach(b => {
      const action = b.dataset.action;
      b.classList.toggle("hidden", !row.contextActions.includes(action));
      if (action === "pin") {
        b.textContent = pinned ? "Unpin from Quick Launch" : "Pin to Quick Launch";
      }
    });

    // Hide dividers whose adjacent sections are empty (e.g. pin/uninstall
    // are app-only, so files/folders must not show trailing gaps).
    const pinVisible = el.querySelector('button[data-action="pin"]')?.classList.contains("hidden") === false;
    const uninstallVisible = ["uninstall", "managepackage"].some(action => row.contextActions.includes(action));
    el.querySelector('hr[data-divider="1"]')?.classList.toggle("hidden", !pinVisible && !uninstallVisible);
    el.querySelector('hr[data-divider="2"]')?.classList.toggle("hidden", !uninstallVisible);

    // Temporarily show to measure actual layout, then position. Measuring
    // while `hidden` returns zero height and always places menu below cursor,
    // where short overlay windows clip it at footer.
    el.classList.remove("hidden");
    const viewportW = window.visualViewport?.width || window.innerWidth;
    // The host keeps WebView's viewport at MAX_HEIGHT for fast resizes, while
    // the native window is only as tall as the current panel.
    const panelRect = panel.getBoundingClientRect();
    const viewportH = Math.min(
      window.visualViewport?.height || window.innerHeight,
      panelRect.bottom,
    );
    const pad = 8;
    el.style.maxHeight = `${Math.max(0, viewportH - pad * 2)}px`;
    const menuW = el.offsetWidth || 180;
    const menuH = el.offsetHeight || 0;

    let left = x + pad;
    if (left + menuW > viewportW - pad) {
      left = x - menuW - pad;
    }
    const below = y + pad;
    const above = y - menuH - pad;
    const top = below + menuH <= viewportH - pad ? below : above;
    el.style.left = `${Math.max(pad, Math.min(left, viewportW - menuW - pad))}px`;
    el.style.top = `${Math.max(pad, Math.min(top, viewportH - menuH - pad))}px`;
  }

  function hideContextMenu() {
    contextMenu.classList.add("hidden");
    ctxTarget = null;
  }

  function menuMatchesInput(query) {
    if (typeof query !== "string") return false;
    return (inCommandMode ? "@" : "") + input.value === query.replace(/^>/, "@");
  }

  function applyContextCapabilities(updates, revision, painted, rows) {
    if (revision !== painted) return;
    for (const update of updates) {
      const row = rows[update.index];
      if (row) {
        row.contextActions = update.actions;
        row.uninstallRevision = update.revision;
      }
    }
  }

  function chosenResultAction(target, action, revision, query) {
    if (!target || target.revision !== revision || target.query !== query ||
        !target.actions.includes(action)) return null;
    if (action === "uninstall" || action === "managepackage") {
      if (!Number.isSafeInteger(target.uninstallRevision)) return null;
      return { index: target.index, revision, query, action, uninstallRevision: target.uninstallRevision };
    }
    return { index: target.index, revision, query, action: action === "pin" && target.pinned ? "unpin" : action };
  }

  contextMenu.addEventListener("click", (e) => {
    const action = e.target.closest("button")?.dataset.action;
    const request = chosenResultAction(ctxTarget, action, paintedRowsRevision, paintedQuery);
    hideContextMenu();
    if (request && menuMatchesInput(request.query)) post("resultAction", request);
    input.focus();
  });

  // ── Chat view ─────────────────────────────────────────────
  function loadChatConversations() {
    try {
      const stored = JSON.parse(localStorage.getItem(CHAT_HISTORY_KEY) || "[]");
      return Array.isArray(stored) ? stored.filter((item) => item && typeof item.id === "string" && Array.isArray(item.messages)).slice(0, 30) : [];
    } catch (_) { return []; }
  }

  // ── Working folder ─────────────────────────────────────────
  // The folder the agent resolves bare names into. It belongs to the
  // conversation, never to the app: a new conversation starts without one and
  // nothing is inherited. The page cannot set it by itself either - the only
  // writer is an approved card from the agent, which arrives as
  // `chatAction.scope`.
  function currentChatScope() {
    const conversation = chatConversations.find((item) => item.id === chatConversationId);
    return conversation && typeof conversation.scope === "string" ? conversation.scope : "";
  }

  function setChatScope(path) {
    closeScopeMenu();
    const conversation = chatConversations.find((item) => item.id === chatConversationId);
    if (!conversation) return;
    const next = typeof path === "string" ? path.trim() : "";
    if (next === currentChatScope()) return;
    // The card and its result stay in the transcript, so the model may still
    // believe the folder is set. The next message says otherwise, once.
    if (!next && currentChatScope()) conversation.scopeCleared = true;
    conversation.scope = next;
    renderChatScope();
    persistChat();
  }

  // One message after a clear is enough to correct the transcript: repeating it
  // would keep relitigating a folder nobody is using any more.
  function pendingScopeCleared() {
    const conversation = chatConversations.find((item) => item.id === chatConversationId);
    return conversation?.scopeCleared === true;
  }

  function takeScopeCleared() {
    const conversation = chatConversations.find((item) => item.id === chatConversationId);
    if (!conversation || conversation.scopeCleared !== true) return false;
    conversation.scopeCleared = false;
    return true;
  }

  function renderChatScope() {
    const chip = $("chat-scope-chip");
    if (!chip) return;
    const path = currentChatScope();
    if (!path) {
      // Nothing left to list: leaving a menu open on a folder that is no longer
      // the conversation's folder would be a lie about what the agent uses.
      closeScopeMenu();
      chip.hidden = true;
      $("chat-scope-button").removeAttribute("title");
      $("chat-scope-button").removeAttribute("aria-label");
      $("chat-scope-label").textContent = "";
      return;
    }
    // Only the last segment fits the strip. The full path is the tooltip, and
    // it is also what a bare name actually resolves into, so nothing in the UI
    // claims a folder the agent is not using.
    const trimmed = path.replace(/[\\/]+$/, "");
    const segment = trimmed.split(/[\\/]/).pop() || trimmed;
    $("chat-scope-label").textContent = segment;
    chip.hidden = false;
    const open = $("chat-scope-button");
    open.title = path;
    open.setAttribute("aria-label", "Browse working folder " + path);
  }

  // --- working-folder dropdown -------------------------------------------
  // Clicking the chip lists the folder the chip names. A file row opens the
  // file, a folder row opens it outside nex, and the small + attaches a file to
  // the next message without leaving the conversation. Nothing here changes the
  // scope itself: only the card the agent raises can do that, and only the ×
  // clears it.

  const SCOPE_MENU_MAX_ROWS = 80;

  function closeScopeMenu(restoreFocus = false) {
    if (!scopeMenuOpen) return;
    scopeMenuOpen = false;
    scopeMenuEntries = [];
    scopeMenuError = "";
    scopeMenuLoading = false;
    scopeMenuFocusAfterLoad = false;
    renderScopeMenu();
    if (restoreFocus) $("chat-scope-button")?.focus();
  }

  function toggleScopeMenu() {
    if (scopeMenuOpen) {
      closeScopeMenu(true);
      return;
    }
    openScopeMenu();
  }

  function openScopeMenu() {
    const path = currentChatScope();
    if (!path) return;
    scopeMenuOpen = true;
    scopeMenuPath = path;
    scopeMenuEntries = [];
    scopeMenuError = "";
    scopeMenuLoading = true;
    scopeMenuFocusAfterLoad = true;
    renderScopeMenu();
    // Anything slower than this is a dead end rather than a slow disk, and an
    // endless spinner in a 300 px menu tells the user nothing.
    armScopeMenuTimeout();
    post("chatListFolder", { path });
  }

  let scopeMenuTimeout = 0;
  function armScopeMenuTimeout() {
    window.clearTimeout(scopeMenuTimeout);
    scopeMenuTimeout = window.setTimeout(() => {
      scopeMenuTimeout = 0;
      if (!scopeMenuOpen || !scopeMenuLoading) return;
      scopeMenuLoading = false;
      scopeMenuError = "This folder took too long to read.";
      renderScopeMenu();
    }, 8000);
  }

  function scopeEntryIcon(isDirectory) {
    return isDirectory
      ? '<svg viewBox="0 0 24 24"><path d="M3.5 7.5h6l2 2h9v9h-17z"/></svg>'
      : '<svg viewBox="0 0 24 24"><path d="M6.5 3.5h7l4 4v13h-11z"/><path d="M13.5 3.5v5h5"/></svg>';
  }

  function renderScopeMenu() {
    chatScopeMenu.hidden = !scopeMenuOpen;
    $("chat-scope-button").setAttribute("aria-expanded", String(scopeMenuOpen));
    if (!scopeMenuOpen) return;

    chatScopeMenuPath.textContent = scopeMenuPath || "";
    chatScopeMenuPath.title = scopeMenuPath || "";
    chatScopeMenuError.hidden = !scopeMenuError;
    chatScopeMenuError.textContent = scopeMenuError;
    chatScopeMenuLoading.hidden = !scopeMenuLoading;
    const showList = !scopeMenuLoading && !scopeMenuError && scopeMenuEntries.length > 0;
    chatScopeMenuList.hidden = !showList;
    chatScopeMenuEmpty.hidden = scopeMenuLoading || !!scopeMenuError || scopeMenuEntries.length !== 0;
    chatScopeMenuList.replaceChildren();
    if (!showList) return;

    for (const entry of scopeMenuEntries.slice(0, SCOPE_MENU_MAX_ROWS)) {
      const row = document.createElement("li");
      row.className = "chat-scope-row";

      const open = document.createElement("button");
      open.type = "button";
      open.className = "chat-scope-row-open";
      open.setAttribute("aria-label", `${entry.isDirectory ? "Open folder" : "Open file"} ${entry.name}`);
      const icon = document.createElement("span");
      icon.className = "chat-scope-row-icon";
      icon.setAttribute("aria-hidden", "true");
      icon.innerHTML = scopeEntryIcon(entry.isDirectory);
      const name = document.createElement("span");
      name.className = "chat-scope-row-name";
      name.textContent = entry.name;
      open.append(icon, name);
      open.addEventListener("click", () => {
        if (!entry.path) return;
        // The same message the results list and transcript cards use, so a file
        // opened from here behaves exactly like one opened from search.
        post("contextAction", { action: "openpath", title: entry.name, path: entry.path });
      });
      row.append(open);

      if (!entry.isDirectory) {
        // Attaching reads the file, so it is offered only where nex can read it.
        const add = document.createElement("button");
        add.type = "button";
        add.className = "chat-scope-row-add";
        add.textContent = "+";
        add.title = `Add ${entry.name} to your message`;
        add.setAttribute("aria-label", `Add ${entry.name} to your message`);
        add.addEventListener("click", () => {
          post("chatAttachPaths", { paths: [entry.path] });
          flashChatNotice(`${entry.name} added to your next message`);
        });
        row.append(add);
      }

      chatScopeMenuList.append(row);
    }

    if (scopeMenuFocusAfterLoad) {
      scopeMenuFocusAfterLoad = false;
      chatScopeMenuList.querySelector(".chat-scope-row-open")?.focus();
    }
  }

  function persistChat() {
    if (!chatConversationId) return;
    const conversation = chatConversations.find((item) => item.id === chatConversationId);
    if (conversation) {
      conversation.messages = chatMessages.slice(-100);
      conversation.updatedAt = Date.now();
      conversation.provider = chatConfig.provider;
      conversation.model = chatConfig.model;
    }
    chatConversations = chatConversations.slice(0, 30);
    try {
      // A preview is a copy of content that already sits on disk, so it is not
      // worth the storage: a long file per step would fill the history quota.
      localStorage.setItem(CHAT_HISTORY_KEY, JSON.stringify(chatConversations, (key, value) => key === "preview" ? undefined : value));
    } catch (_) {}
  }

  function newChatConversation() {
    invalidateChatRequest();
    clearChatContextSelection();
    chatStreaming = false;
    chatConversationId = "chat-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 7);
    chatMessages = [];
    chatConversations.unshift({ id: chatConversationId, title: "New conversation", messages: [], updatedAt: Date.now(), provider: chatConfig.provider, model: chatConfig.model, scope: "" });
    setChatHistoryOpen(false);
    chatHistory.replaceChildren();
    renderChatMessages();
    updateChatStreamingState();
    chatLiveStatus.textContent = "";
    chatNotice.textContent = "";
    chatNotice.classList.remove("error");
    persistChat();
    chatInput.focus();
    resizeChatInput();
    postChatResize();
  }

  // One action as a plain-text line. Cards are DOM siblings of the message
  // body, so serialising only `content` silently dropped them and a copied
  // transcript lost every result it showed on screen.
  function chatActionAsText(action) {
    const label = CHAT_ACTION_LABELS[action.tool] || (action.ok ? "Done" : "Not done");
    const parts = [action.ok ? "\u2713" : "\u00d7", label];
    if (action.target) parts.push(action.target);
    else if (action.summary) parts.push(action.summary.trim());
    return parts.join(" ");
  }

  function chatMessageAsText(message) {
    const lines = [];
    if (Array.isArray(message.actions)) {
      for (const action of message.actions) lines.push(chatActionAsText(action));
    }
    if (typeof message.content === "string" && message.content.trim()) lines.push(message.content.trim());
    return lines.join("\n");
  }

  function copyChatTranscript() {
    const text = chatMessages
      .filter((message) => message && chatMessageAsText(message))
      .map((message) => `${message.role === "user" ? "You" : "Assistant"}: ${chatMessageAsText(message)}`)
      .join("\n\n");
    if (!text) { flashChatNotice("Nothing to copy yet."); return; }
    navigator.clipboard.writeText(text).then(
      () => flashChatNotice("Transcript copied."),
      () => flashChatNotice("Copy unavailable."),
    );
  }

  function saveChatTitle() {
    const conversation = chatConversations.find((item) => item.id === chatConversationId);
    if (!conversation || conversation.title !== "New conversation") return;
    const first = chatMessages.find((message) => message.role === "user");
    if (first) conversation.title = first.content.trim().replace(/\s+/g, " ").slice(0, 54) || "New conversation";
  }

  // Absolute dates force the reader to do subtraction; relative ones do it
  // for them. Same-day entries say the time, everything older says the day.
  function relativeChatDate(timestamp) {
    const then = new Date(timestamp);
    const now = new Date();
    const sameDay = then.toDateString() === now.toDateString();
    if (sameDay) return then.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    const days = Math.floor((now - then) / 86400000);
    if (days === 1) return "Yesterday";
    if (days < 7) return then.toLocaleDateString([], { weekday: "long" });
    return then.toLocaleDateString([], { month: "short", day: "numeric" });
  }

  function renderChatHistory() {
    // A head with a count gives the list a name; the list scrolls under it so
    // the header stays put while older conversations scroll past.
    chatHistory.replaceChildren();
    const head = document.createElement("div");
    head.className = "chat-history-head";
    const heading = document.createElement("div");
    heading.className = "chat-history-title";
    heading.textContent = "History";
    const count = document.createElement("span");
    count.className = "chat-history-count";
    count.textContent = chatConversations.length ? String(chatConversations.length) : "";
    head.append(heading, count);
    chatHistory.appendChild(head);
    const list = document.createElement("div");
    list.className = "chat-history-list";
    chatHistory.appendChild(list);
    if (!chatConversations.length) {
      const empty = document.createElement("div");
      empty.className = "chat-history-empty";
      empty.textContent = "Your conversations will appear here.";
      list.appendChild(empty);
      return;
    }
    for (const conversation of chatConversations.slice().sort((a, b) => b.updatedAt - a.updatedAt)) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "chat-history-item" + (conversation.id === chatConversationId ? " active" : "");
      const title = document.createElement("strong");
      title.textContent = conversation.title || "New conversation";
      // Two lines: what it was, and when. The date no longer vanishes to make
      // room for delete - both can be true at once, and a date that disappears
      // on hover reads as the row forgetting its own metadata.
      const meta = document.createElement("span");
      meta.className = "chat-meta";
      const date = document.createElement("span");
      date.className = "chat-date";
      date.textContent = relativeChatDate(conversation.updatedAt || Date.now());
      const del = document.createElement("button");
      del.type = "button";
      del.className = "chat-delete";
      del.title = "Delete conversation";
      del.setAttribute("aria-label", "Delete conversation");
      del.innerHTML = '<svg viewBox="0 0 24 24"><path d="M3 6h18M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2m3 0-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/></svg>';
      del.addEventListener("click", (event) => {
        event.stopPropagation();
        deleteChatConversation(conversation.id);
      });
      meta.append(date, del);
      button.append(title, meta);
      button.addEventListener("click", () => {
        invalidateChatRequest();
        clearChatContextSelection();
        chatConversationId = conversation.id;
        chatMessages = conversation.messages.slice(-100);
        chatConfig.provider = conversation.provider || chatConfig.provider;
        chatConfig.model = conversation.model || chatConfig.model;
        chatModelInput.value = chatConfig.model;
        syncChatModelChoice();
        setChatHistoryOpen(false);
        renderChatMessages();
        renderChatScope();
        updateChatStreamingState(false);
        chatLiveStatus.textContent = "";
        chatNotice.textContent = "";
        chatNotice.classList.remove("error");
        chatInput.focus();
      });
      list.appendChild(button);
    }
  }

  function deleteChatConversation(id) {
    chatConversations = chatConversations.filter((item) => item.id !== id);
    if (id === chatConversationId) newChatConversation();
    else persistChat();
    renderChatHistory();
  }

  // Inline markup: recursive descent so emphasis nests (strong in em,
  // em in strong, code never nests). Boundaries keep `a*b` math and
  // `foo_bar` identifiers literal; links stay http(s)-only so no
  // javascript:/data: URL can ever reach href (all text via textContent).
  function appendChatInline(parent, value) {
    const text = String(value);
    appendChatInlineRange(parent, text, 0, text.length);
  }

  function isWordChar(ch) {
    return !!ch && /[\p{L}\p{N}_]/u.test(ch);
  }

  // Find `marker` at/after `from` whose far side is not a word char
  // (closer rule). Returns index or -1.
  function findInlineCloser(text, marker, from, end) {
    let at = text.indexOf(marker, from);
    while (at !== -1 && at + marker.length <= end) {
      if (!isWordChar(text[at + marker.length] || "")) return at;
      at = text.indexOf(marker, at + 1);
    }
    return -1;
  }

  function appendChatInlineRange(parent, text, start, end) {
    let i = start;
    let buf = "";
    const flush = () => {
      if (buf) parent.appendChild(document.createTextNode(buf));
      buf = "";
    };
    while (i < end) {
      const ch = text[i];
      // Backslash escape: \* → literal * (punctuation only).
      if (ch === "\\" && i + 1 < end && /[\\`*_{}\[\]()#+\-.!|>]/.test(text[i + 1])) {
        buf += text[i + 1];
        i += 2;
        continue;
      }
      // Code span: run of n backticks closed by the same run.
      if (ch === "`") {
        let n = 0;
        while (i + n < end && text[i + n] === "`") n++;
        let close = text.indexOf("`".repeat(n), i + n);
        while (close !== -1 && close + n <= end) {
          const runOk = text[close + n] !== "`" && text[close - 1] !== "`";
          if (runOk) break;
          close = text.indexOf("`".repeat(n), close + 1);
        }
        if (close !== -1 && close + n <= end) {
          flush();
          const node = document.createElement("code");
          node.textContent = text.slice(i + n, close);
          parent.appendChild(node);
          i = close + n;
          continue;
        }
        buf += ch;
        i++;
        continue;
      }
      // Links/images: [label](https://…) — image ! prefix degrades to a link.
      if (ch === "[" || (ch === "!" && text[i + 1] === "[")) {
        const open = ch === "[" ? i : i + 1;
        const labelEnd = text.indexOf("]", open + 1);
        const urlMatch = labelEnd !== -1 && labelEnd + 1 < end
          ? /^\(https?:\/\/[^)\s]+\)/.exec(text.slice(labelEnd + 1, end))
          : null;
        if (urlMatch) {
          flush();
          const node = document.createElement("a");
          appendChatInlineRange(node, text, open + 1, labelEnd);
          node.href = urlMatch[0].slice(1, -1);
          node.target = "_blank";
          node.rel = "noopener noreferrer";
          parent.appendChild(node);
          i = labelEnd + 1 + urlMatch[0].length;
          continue;
        }
        buf += ch;
        i++;
        continue;
      }
      // Bare URLs: https://… and www.… (trailing punctuation trimmed).
      if (
        text.startsWith("https://", i) || text.startsWith("http://", i) ||
        text.startsWith("www.", i)
      ) {
        const rest = text.slice(i, end);
        const raw = /^(?:https?:\/\/|www\.)[^\s<>()]+/.exec(rest);
        if (raw) {
          let url = raw[0].replace(/[.,;:!?]+$/, "");
          while (url.endsWith(")") && (url.match(/\(/g) || []).length < (url.match(/\)/g) || []).length) {
            url = url.slice(0, -1);
          }
          if (url.replace(/^www\./, "").length > 4) {
            flush();
            const node = document.createElement("a");
            node.textContent = url;
            node.href = url.startsWith("www.") ? "https://" + url : url;
            node.target = "_blank";
            node.rel = "noopener noreferrer";
            parent.appendChild(node);
            i += url.length;
            continue;
          }
        }
        buf += ch;
        i++;
        continue;
      }
      // Strong/emphasis/strike: longest marker first, opener needs a
      // non-word char before it (or string start).
      const markers = ["***", "___", "**", "__", "~~", "*", "_"];
      let matched = null;
      for (const marker of markers) {
        if (
          text.startsWith(marker, i) && i + marker.length <= end &&
          (i === start || !isWordChar(text[i - 1] || ""))
        ) {
          const close = findInlineCloser(text, marker, i + marker.length, end);
          if (close !== -1) {
            matched = { marker, close };
            break;
          }
        }
      }
      if (matched) {
        flush();
        const { marker, close } = matched;
        const tag = marker[0] === "~" ? "del" : marker.length >= 2 ? "strong" : "em";
        const inner = document.createElement(tag);
        if (marker.length === 3) {
          const mid = document.createElement(marker[0] === "~" ? "strong" : "em");
          appendChatInlineRange(mid, text, i + 3, close);
          inner.appendChild(mid);
        } else {
          appendChatInlineRange(inner, text, i + marker.length, close);
        }
        parent.appendChild(inner);
        i = close + marker.length;
        continue;
      }
      buf += ch;
      i++;
    }
    flush();
  }

  function chatTableCells(line) {
    return line.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((cell) => cell.trim());
  }

  // Renders a reply that is still arriving.
  //
  // The transcript used to append every delta to one text node, so an answer
  // was plain text until the last token and only then became a list, a table or
  // a code card. A 200-item list arrived as one unreadable paragraph and was
  // replaced wholesale at the end.
  //
  // The fix is not "re-parse everything on every delta", because markdown is
  // ambiguous while it is incomplete: `1.` may be a list or text, `**bo` is not
  // bold yet, and re-parsing each token makes a line visibly flip back and
  // forth. That is worse than one swap at the end.
  //
  // Instead the *completed* prefix is rendered and only the last, still-being-
  // written line is left as plain text. A line's rendering is therefore decided
  // once, when its newline arrives, and never revisited - so there is no
  // flicker, and everything already settled on screen is properly formatted.
  //
  // An unclosed code fence is handled deliberately: the fence is complete as a
  // *decision* even though its content is not, so the card is rendered and
  // grows as text arrives instead of appearing at the end. Closed fences inside
  // the prefix render normally.
  function renderChatStreamingPrefix(target, markdown) {
    const text = String(markdown || "").replace(/\r/g, "");
    const cut = text.lastIndexOf("\n");
    // No newline yet: the whole reply is one in-flight line, so show it plain.
    if (cut < 0) {
      target.replaceChildren(document.createTextNode(text));
      return;
    }
    const settled = text.slice(0, cut + 1);
    const inFlight = text.slice(cut + 1);
    renderChatMarkdown(target, settled);
    // Fences are counted on the settled part only: an odd count means one is
    // open, and its content is still arriving.
    const openFence = (settled.match(/^\s*```/gm) || []).length % 2 === 1;
    if (openFence) {
      // The renderer already produced a code card from the partial source, so
      // only the still-arriving tail of that block needs to be added to it.
      if (inFlight) {
        const card = target.querySelector(".chat-code-block:last-of-type");
        const slot = card && card.querySelector("pre code");
        if (slot) slot.appendChild(document.createTextNode(inFlight));
        else target.appendChild(document.createTextNode(inFlight));
      }
      return;
    }
    if (inFlight) {
      // A separate <p> so the in-flight line sits on its own rather than being
      // glued to the end of the last rendered block.
      const line = document.createElement("p");
      line.className = "chat-streaming-line";
      line.textContent = inFlight;
      target.appendChild(line);
    }
  }

  function renderChatMarkdown(target, markdown) {
    target.replaceChildren();
    const lines = String(markdown || "").replace(/\r/g, "").split("\n");
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      if (!line.trim()) { i++; continue; }
      if (line.trim().startsWith("```")) {
        const language = line.trim().slice(3).trim().slice(0, 24) || "Code";
        const source = [];
        i++;
        while (i < lines.length && !lines[i].trim().startsWith("```")) source.push(lines[i++]);
        if (i < lines.length) i++;
        target.appendChild(renderChatCodeCard(source.join("\n"), language));
        continue;
      }
      if (i + 1 < lines.length && line.includes("|") && /^\s*\|?\s*:?-{3,}/.test(lines[i + 1])) {
        const table = document.createElement("table"); table.className = "chat-table";
        const wrap = document.createElement("div"); wrap.className = "chat-table-wrap";
        const header = document.createElement("tr");
        for (const cell of chatTableCells(line)) { const th = document.createElement("th"); appendChatInline(th, cell); header.appendChild(th); }
        const thead = document.createElement("thead"); thead.appendChild(header); table.appendChild(thead);
        i += 2;
        const body = document.createElement("tbody");
        while (i < lines.length && lines[i].includes("|")) {
          const row = document.createElement("tr");
          for (const cell of chatTableCells(lines[i])) { const td = document.createElement("td"); appendChatInline(td, cell); row.appendChild(td); }
          body.appendChild(row); i++;
        }
        table.appendChild(body); wrap.appendChild(table); target.appendChild(wrap); continue;
      }
      const heading = /^(#{1,6})\s+(.+)$/.exec(line);
      if (heading) {
        const level = Math.min(heading[1].length, 6);
        const node = document.createElement("h" + level);
        appendChatInline(node, heading[2].replace(/\s+#+$/, ""));
        target.appendChild(node);
        i++;
        continue;
      }
      if (/^\s*(---|\*\*\*|___)\s*$/.test(line)) {
        target.appendChild(document.createElement("hr"));
        i++;
        continue;
      }
      if (/^\s*>/.test(line)) {
        const quote = document.createElement("blockquote");
        while (i < lines.length && /^\s*>/.test(lines[i])) { const p = document.createElement("p"); appendChatInline(p, lines[i++].replace(/^\s*>\s?/, "")); quote.appendChild(p); }
        target.appendChild(quote); continue;
      }
      const listMatch = /^(\s*)([-*+] |\d+\. )(.*)$/.exec(line);
      if (listMatch) {
        // Indent-nested lists via a level stack; `- [ ]`/`- [x]` tasks
        // get a ☐/☒ marker. Continuation lines fold into the open item.
        const stack = [];
        const indentOf = (s) => s.replace(/\t/g, "    ").length;
        while (i < lines.length) {
          const raw = lines[i];
          if (!raw.trim()) break;
          const item = /^(\s*)([-*+] |\d+\. )(.*)$/.exec(raw);
          if (item) {
            const indent = indentOf(item[1]);
            const ordered = /^\d+\./.test(item[2]);
            while (stack.length && indent < stack[stack.length - 1].indent) stack.pop();
            if (!stack.length || indent > stack[stack.length - 1].indent) {
              const listNode = document.createElement(ordered ? "ol" : "ul");
              if (stack.length) {
                const host = stack[stack.length - 1].node.lastChild;
                (host || stack[stack.length - 1].node).appendChild(listNode);
              } else {
                target.appendChild(listNode);
              }
              stack.push({ indent, ordered, node: listNode });
            } else if (ordered !== stack[stack.length - 1].ordered) {
              break;
            }
            const top = stack[stack.length - 1];
            const li = document.createElement("li");
            const task = /^\[([ xX])\] (.*)$/.exec(item[3]);
            if (task && !ordered) {
              const mark = document.createElement("span");
              mark.className = "chat-task-marker";
              mark.textContent = task[1].toLowerCase() === "x" ? "☒" : "☐";
              mark.setAttribute("aria-hidden", "true");
              li.appendChild(mark);
              li.appendChild(document.createTextNode(" "));
              appendChatInline(li, task[2]);
            } else {
              appendChatInline(li, item[3]);
            }
            top.node.appendChild(li);
            i++;
            continue;
          }
          // Indented continuation folds into the open item; anything
          // else ends the list.
          if (stack.length && /^\s+\S/.test(raw)) {
            const top = stack[stack.length - 1];
            const li = top.node.lastChild;
            if (li) {
              li.appendChild(document.createTextNode(" "));
              appendChatInline(li, raw.trim());
              i++;
              continue;
            }
          }
          break;
        }
        continue;
      }
      const indented = /^(?: {4}|\t)(.*)$/.exec(line);
      if (indented) {
        const source = [];
        while (i < lines.length) {
          const m = /^(?: {4}|\t)(.*)$/.exec(lines[i]);
          if (!m) break;
          source.push(m[1]);
          i++;
        }
        const block = document.createElement("div"); block.className = "chat-code-block";
        const pre = document.createElement("pre"); const code = document.createElement("code");
        code.textContent = source.join("\n"); pre.appendChild(code); block.appendChild(pre);
        target.appendChild(block); continue;
      }
      const paragraph = document.createElement("p");
      const paragraphLines = [];
      while (i < lines.length && lines[i].trim() && !lines[i].trim().startsWith("```") && !/^(#{1,6})\s/.test(lines[i]) && !/^\s*(---|\*\*\*|___)\s*$/.test(lines[i]) && !/^\s*>/.test(lines[i]) && !/^\s*([-*+] |\d+\. )/.test(lines[i])) paragraphLines.push(lines[i++]);
      appendChatInline(paragraph, paragraphLines.join("\n")); target.appendChild(paragraph);
    }
  }

  // What the run is doing, as a line in the transcript instead of a status that
  // nothing renders. The composer's live region stays in step for screen
  // readers; the line is the visible half.
  function renderChatTraceLine(text, stopped = false) {
    const line = document.createElement("div");
    line.className = stopped ? "chat-trace chat-trace-stopped" : "chat-trace";
    line.setAttribute("role", "status");
    const icon = document.createElement("span");
    icon.className = "chat-trace-icon";
    icon.setAttribute("aria-hidden", "true");
    icon.appendChild(chatIcon("terminal"));
    const title = document.createElement("span");
    title.className = "chat-trace-title";
    title.textContent = text;
    line.append(icon, title);
    return line;
  }

  function setChatLiveStatus(text) {
    chatLiveStatus.textContent = text;
    const last = chatMessages[chatMessages.length - 1];
    const article = last && last.role === "assistant"
      ? chatMessagesEl.querySelector('[data-message-id="' + CSS.escape(last.id) + '"]')
      : null;
    const line = article && article.querySelector(".chat-trace");
    // A status with no request behind it is the composer talking ("Listening."),
    // not the answer working, so it does not belong in the transcript.
    if (!article || !chatActiveRequest || !text.trim()) {
      if (line) line.remove();
      return;
    }
    if (line) {
      line.querySelector(".chat-trace-title").textContent = text;
      return;
    }
    article.appendChild(renderChatTraceLine(text));
  }

  // The waiting state for an answer: three dots and a line for assistive tech.
  // The dots are decoration; the status is what gets read out.
  function renderChatLoading() {
    const loading = document.createElement("div");
    loading.className = "chat-loading";
    loading.setAttribute("role", "status");
    for (let i = 0; i < 3; i++) {
      const dot = document.createElement("span");
      dot.setAttribute("aria-hidden", "true");
      loading.appendChild(dot);
    }
    const label = document.createElement("span");
    label.className = "chat-visually-hidden";
    label.textContent = "Nex is responding";
    loading.appendChild(label);
    return loading;
  }

  function renderChatMessages(streamOnly = false) {
    const atBottom = chatScroll.scrollHeight - chatScroll.scrollTop - chatScroll.clientHeight < 42;
    chatEmpty.hidden = chatMessages.length > 0;
    chatScroll.classList.toggle("is-empty", chatMessages.length === 0);
    // History is always reachable; copy and new need a transcript. The state
    // lives on the view so the stylesheet decides which of the three show.
    chatView.classList.toggle("has-transcript", chatMessages.length > 0);
    $("chat-copy-button").disabled = chatMessages.length === 0;
    $("chat-new-button").disabled = chatMessages.length === 0;
    if (!streamOnly) {
      if (chatRenderFrame) {
        cancelAnimationFrame(chatRenderFrame);
        chatRenderFrame = 0;
      }
      chatStreamMessageId = "";
      chatStreamOffset = 0;
      chatMessagesEl.replaceChildren();
      for (const message of chatMessages) {
        const article = document.createElement("article");
        // `message.error` is the old shape: the whole reply tinted red. Only
        // transcripts saved before errorText keep it, so a reloaded history does
        // not silently lose its warning.
        article.className = "chat-message " + (message.role === "user" ? "user" : "assistant")
          + (message.error && !message.errorText ? " error" : "");
        // A reply with actions gets one surface around cards and prose, so the
        // result reads as part of the answer instead of a separate widget.
        if (message.role === "assistant" && Array.isArray(message.actions) && message.actions.length && !message.error) {
          article.classList.add("has-surface");
        }
        article.dataset.messageId = message.id;
        if (Array.isArray(message.actions) && message.actions.length) {
          const list = document.createElement("div");
          list.className = "chat-actions";
          for (const action of message.actions) list.appendChild(renderChatActionCard(action));
          article.appendChild(list);
        }
        const content = document.createElement("div"); content.className = "chat-message-content";
        // An answer that has not produced a token yet shows the waiting dots
        // instead of an empty block. Only the newest answer can be waiting:
        // an older one that never got its first token - a superseded request,
        // or a turn that ended on an error - would otherwise show dots again
        // the moment any request is active.
        const awaitingFirstToken = message.role === "assistant" && message.incomplete
          && !message.content && chatActiveRequest
          && message === chatMessages[chatMessages.length - 1];
        if (awaitingFirstToken) {
          content.appendChild(renderChatLoading());
        } else {
          renderChatMarkdown(content, message.content);
          if (!message.content) content.hidden = true;
        }
        article.appendChild(content);
        // The failure is its own block, never a tint: a turn that already has
        // cards or prose must not read as though all of it failed.
        if (message.errorText) {
          const failed = document.createElement("div");
          failed.className = "chat-message-error";
          failed.textContent = message.errorText;
          article.appendChild(failed);
        }
        if (Array.isArray(message.localContext) && message.localContext.length) {
          const context = document.createElement("div");
          context.className = "chat-message-context";
          context.textContent = "Context shared: " + message.localContext.join(" · ");
          article.appendChild(context);
        }
        chatMessagesEl.appendChild(article);
        // The running line belongs to the answer being written, so it is drawn
        // with it and survives the re-render that a step triggers. A stopped
        // answer has to say so after the request is gone, so the mark lives on
        // the message and is drawn wherever that message ends up.
        if (message.role === "assistant") {
          if (message.stopped) {
            article.appendChild(renderChatTraceLine("Response stopped", true));
          } else if (message === chatMessages[chatMessages.length - 1] && chatActiveRequest
            && chatLiveStatus.textContent.trim()) {
            article.appendChild(renderChatTraceLine(chatLiveStatus.textContent.trim()));
          }
        }
        if (message.role === "assistant" && message.content && !message.error) {
          const actions = document.createElement("div"); actions.className = "chat-message-actions";
          const copy = document.createElement("button"); copy.type = "button"; copy.textContent = "Copy"; copy.dataset.tip = "Copy response";
          copy.addEventListener("click", async () => {
            try { await navigator.clipboard.writeText(chatMessageAsText(message)); copy.textContent = "Copied"; setTimeout(() => { copy.textContent = "Copy"; }, 1100); }
            catch (_) { copy.textContent = "Unavailable"; }
          });
          actions.appendChild(copy);
          if (message.id === chatMessages.filter((item) => item.role === "assistant").slice(-1)[0]?.id) {
            const messageIndex = chatMessages.findIndex((item) => item.id === message.id);
            const precedingUser = chatMessages.slice(0, messageIndex).reverse().find((item) => item.role === "user");
            if (!precedingUser?.localContext?.length) {
              const regenerate = document.createElement("button"); regenerate.type = "button"; regenerate.textContent = "Regenerate"; regenerate.dataset.tip = "Try another response";
              regenerate.disabled = chatStreaming;
              regenerate.addEventListener("click", () => regenerateChatResponse(message.id));
              actions.appendChild(regenerate);
            }
          }
          article.appendChild(actions);
        }
      }
    } else {
      const message = chatMessages[chatMessages.length - 1];
      if (message) {
        const article = chatMessagesEl.querySelector('[data-message-id="' + CSS.escape(message.id) + '"]');
        if (article) {
          const content = article.querySelector(".chat-message-content");
          if (chatStreamMessageId !== message.id) {
            chatStreamMessageId = message.id;
            chatStreamOffset = 0;
            content.classList.add("chat-streaming-text");
            content.replaceChildren(document.createTextNode(""));
          }
          if (message.content.length > chatStreamOffset) {
            content.hidden = false;
            renderChatStreamingPrefix(content, message.content);
            chatStreamOffset = message.content.length;
          }
        }
      }
    }
    if (atBottom) chatScroll.scrollTop = chatScroll.scrollHeight;
    syncChatJumpBottom();
    // The running row is not part of any message, so a re-render drops it. Put
    // it back where the finished card will land.
    renderChatRunningAction();
  }

  function postChatResize(settleFrames = 0) {
    schedulePanelHeight(settleFrames);
  }

  /// Post the panel's height once per frame, latest request winning.
  ///
  /// `settleFrames` delays the measurement by that many frames. The close path
  /// needs it: immediately after a view's class is removed the search surface
  /// has not been laid out yet, so the panel measures at the clamp floor and
  /// the window would collapse and then re-expand.
  function schedulePanelHeight(settleFrames) {
    if (resizeRaf) cancelAnimationFrame(resizeRaf);
    const measureNow = () => {
      resizeRaf = 0;
      const height = Math.ceil(panel.getBoundingClientRect().height);
      if (height > 0) {
        lastH = height;
        post("resize", { v: height, immediate: true, src: "sched" });
      }
    };
    if (settleFrames > 0) {
      resizeRaf = requestAnimationFrame(() => {
        resizeRaf = requestAnimationFrame(measureNow);
      });
    } else {
      resizeRaf = requestAnimationFrame(measureNow);
    }
  }

  function resizeChatInput() {
    chatInput.style.height = "auto";
    chatInput.style.height = Math.min(112, Math.max(27, chatInput.scrollHeight)) + "px";
    chatInput.style.overflowY = chatInput.scrollHeight > 112 ? "auto" : "hidden";
    // Relax the pill into a box once pasted text needs real room.
    chatInput.closest(".chat-composer-shell")?.classList.toggle("grown", chatInput.scrollHeight > 56);
  }

  function chatProviderName(provider) {
    return provider === "codex" ? "ChatGPT" : "OpenAI compatible";
  }

  function syncChatConfig() {
    const provider = chatConfig.provider || "codex";
    chatProviderInput.value = provider;
    chatProviderChoice.textContent = provider === "codex" ? "ChatGPT account" : "OpenAI-compatible API";
    for (const option of chatProviderOptions.querySelectorAll("[data-chat-provider]")) {
      option.setAttribute("aria-selected", String(option.dataset.chatProvider === provider));
    }
    chatProviderButton.setAttribute("aria-expanded", String(!chatProviderOptions.hidden));
    chatModelInput.value = chatConfig.model || (provider === "codex" ? (chatModels[0]?.id || "gpt-6-luna") : "");
    syncChatModelChoice();
    chatBaseUrlInput.value = chatConfig.baseUrl || "https://api.openai.com/v1";
    // The custom-endpoint section exists only for the API provider; hiding the
    // two fields left an orphaned "Custom endpoint" heading behind.
    const endpointSection = $("chat-endpoint-section");
    if (endpointSection) endpointSection.hidden = provider !== "openai-compatible";
    chatEndpointField.hidden = provider !== "openai-compatible";
    chatKeyField.hidden = provider !== "openai-compatible";
    chatConnectButton.hidden = provider !== "codex" || !!chatConfig.accountConnected;
    chatDisconnectButton.hidden = provider !== "codex" || !chatConfig.accountConnected;
    chatCheckButton.hidden = provider !== "codex";
    chatCheckButton.textContent = chatConfig.accountConnected ? "Refresh status" : "Check connection";
    chatApiKeyInput.placeholder = chatConfig.hasKey ? "Saved — leave blank to keep" : "Enter an API key";
    chatRemoveKeyButton.hidden = provider !== "openai-compatible" || !chatConfig.hasKey;
    chatConnectionHint.textContent = provider === "openai-compatible"
      ? (chatConfig.hasKey ? "A key is saved securely on this device. Leave blank to keep it, or enter a replacement." : "No API key is saved. Enter a key, then save. It is encrypted for your Windows account.")
      : (chatConfig.accountConnected
        ? "Nex is connected to ChatGPT. Your sign-in is stored securely in Nex's app data."
        : "Connect your ChatGPT account to Nex in your browser. If you're reconnecting after an app update, sign in again.");
    $("chat-provider-label").textContent = chatProviderName(provider);
    $("chat-model-label").textContent = chatConfig.model || "Choose a model";
    // The chip is the settings trigger, so it reports whether the sheet is open.
    const modelButton = $("chat-model-button");
    if (modelButton) modelButton.setAttribute("aria-expanded", String(!chatSettings.hidden));
  }

  function setChatSettingsOpen(open) {
    chatSettings.hidden = !open;
    panel.classList.toggle("chat-settings-open", open);
    $("chat-model-button").setAttribute("aria-expanded", String(open));
    if (open) setChatHistoryOpen(false);
    else { closeChatModelOptions(); closeChatProviderOptions(); }
    chatMenuScrim.hidden = chatSettings.hidden && chatHistory.hidden;
  }

  $("chat-settings-close").addEventListener("click", () => setChatSettingsOpen(false));

  function setChatHistoryOpen(open) {
    chatHistory.hidden = !open;
    panel.classList.toggle("chat-history-open", open);
    chatMenuScrim.hidden = chatSettings.hidden && chatHistory.hidden;
  }

  function openChatView(fromMedia = false) {
    if (chatOpen) return;
    chatReturnToMedia = !!fromMedia;
    if (whatsNewOpen) closeWhatsNew();
    if (mediaOpen) closeMediaView();
    topPower.closeMenu(); topPower.closeConfirm(); hideContextMenu();
    chatOpen = true;
    chatView.setAttribute("aria-hidden", "false");
    panel.classList.add("chat-open");
    if (!chatConversationId) {
      // Reuse a fresh empty conversation instead of stacking a new one
      // on every restart.
      const recent = chatConversations.slice().sort((a, b) => b.updatedAt - a.updatedAt)[0];
      if (recent && recent.messages.length === 0) {
        chatConversationId = recent.id;
        chatMessages = [];
      } else newChatConversation();
    } else if (!chatConversations.some((conversation) => conversation.id === chatConversationId)) newChatConversation();
    renderChatMessages();
    renderChatScope();
    post("chatState");
    resizeChatInput();
    postChatResize();
    chatInput.focus();
  }

  function closeChatView(restorePrevious) {
    if (!chatOpen) return;
    if (chatPickerRequested || chatFilePickerOpen) closeChatFilePicker(true, false);
    chatOpen = false;
    chatView.setAttribute("aria-hidden", "true");
    setChatSettingsOpen(false);
    setChatHistoryOpen(false);
    panel.classList.remove("chat-open");
    if (chatRecognition) { try { chatRecognition.stop(); } catch (_) {} chatRecognition = null; }
    // Deferred: measured now, the panel is still at the clamp floor because
    // the search surface restored below has not been laid out yet.
    postChatResize(2);
    if (restorePrevious && chatReturnToMedia && mediaState && mediaState.active) openMediaView();
    else input.focus();
    chatReturnToMedia = false;
  }

  function updateChatStreamingState(active = chatStreaming) {
    chatStreaming = !!active;
    chatView.classList.toggle("is-streaming", chatStreaming);
    chatSendButton.title = chatStreaming ? "Stop response" : "Send message";
    chatSendButton.setAttribute("aria-label", chatStreaming ? "Stop response" : "Send message");
    chatSendButton.disabled = !chatStreaming && !chatInput.value.trim();
  }

  /**
   * A call the model proposed, shown before it runs.
   *
   * The exact target is displayed rather than a paraphrase: the user is
   * approving the real value, so a card that described the action instead of
   * naming it would be a decoration, not a check.
   */
  // A completed action, shown where it happened in the transcript.
  // What a tool is called is not what the user did, so the label is spelled out.
  const CHAT_ACTION_LABELS = {
    open_path: "Opened",
    reveal_path: "Showed in Explorer",
    open_url: "Opened link",
    create_folder: "Created folder",
    create_file: "Created file",
    read_file: "Read",
    search_paths: "Searched",
    pc_specs: "Read PC specs",
    move_path: "Moved",
    copy_path: "Copied",
    // Delete is the only action here that cannot be taken back, so it gets its
    // own verb rather than sharing a generic "Done".
    delete_path: "Deleted",
  };
  // 24x24 stroke icons. The gutter shows what the step touched; the row colour
  // shows whether it worked, so a tick is not needed for every row.
  const CHAT_ICON_PATHS = {
    folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
    file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>',
    move: '<path d="M5 12h13"/><path d="M13 7l5 5-5 5"/>',
    open: '<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>',
    link: '<path d="M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1"/><path d="M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1"/>',
    read: '<path d="M12 7v14"/><path d="M3 5h6a3 3 0 0 1 3 2 3 3 0 0 1 3-2h6v14h-6a3 3 0 0 0-3 2 3 3 0 0 0-3-2H3z"/>',
    search: '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.6-3.6"/>',
    copy: '<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h8"/>',
    delete: '<path d="M3 6h18"/><path d="M9 6V4h6v2"/><path d="M6 6l1 14h10l1-14"/>',
    terminal: '<path d="M4 17l6-6-6-6"/><path d="M12 19h8"/>',
    check: '<path d="M4 12.5 9 17.5 20 6.5"/>',
    fail: '<path d="M6 6l12 12"/><path d="M18 6 6 18"/>',
  };
  const CHAT_ACTION_ICONS = {
    open_path: "open",
    reveal_path: "folder",
    open_url: "link",
    create_folder: "folder",
    create_file: "file",
    read_file: "read",
    search_paths: "search",
    move_path: "move",
    copy_path: "copy",
    delete_path: "delete",
  };

  function chatIcon(name) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.innerHTML = CHAT_ICON_PATHS[name] || CHAT_ICON_PATHS.file;
    return svg;
  }

  // A tokeniser, not a parser. Comments, strings, numbers and keywords are
  // enough to make a snippet readable, and it only ever builds text nodes, so
  // the source cannot turn into markup.
  const CHAT_CODE_SYNTAX = {
    clike: {
      line: ["//"],
      block: ["/*", "*/"],
      keywords: "as async await break case catch class const continue default delete do else enum export extends false finally fn for from function if impl import in instanceof interface let loop match mod mut new null or pub readonly ref return self static struct super switch this throw trait true try type typeof undefined unsafe use var void where while",
    },
    python: {
      line: ["#"],
      keywords: "and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield",
    },
    shell: {
      line: ["#"],
      keywords: "case do done elif else esac export fi for function if in local return set then until while echo exit",
    },
    json: {
      keywords: "true false null",
    },
    css: {
      block: ["/*", "*/"],
    },
  };
  const CHAT_CODE_LANGUAGES = {
    js: "clike", javascript: "clike", ts: "clike", typescript: "clike", jsx: "clike", tsx: "clike",
    rs: "clike", rust: "clike", go: "clike", java: "clike", c: "clike", cpp: "clike", cs: "clike",
    swift: "clike", kt: "clike", toml: "clike", ini: "clike",
    py: "python", python: "python",
    sh: "shell", bash: "shell", zsh: "shell", ps1: "shell", powershell: "shell", bat: "shell", cmd: "shell",
    json: "json", json5: "json",
    css: "css",
  };

  function highlightChatCode(source, language) {
    const fragment = document.createDocumentFragment();
    const syntax = CHAT_CODE_SYNTAX[CHAT_CODE_LANGUAGES[String(language).toLowerCase()]];
    if (!syntax) { fragment.append(document.createTextNode(source)); return fragment; }
    const escape = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const parts = [];
    if (syntax.block) parts.push(escape(syntax.block[0]) + "[\\s\\S]*?" + escape(syntax.block[1]));
    if (syntax.line) parts.push("(?:" + syntax.line.map((start) => escape(start) + "[^\\n]*").join("|") + ")");
    parts.push('"(?:\\\\.|[^"\\\\\\n])*"', "'(?:\\\\.|[^'\\\\\\n])*'", "`(?:\\\\.|[^`\\\\])*`");
    parts.push("\\b(?:0[xX][0-9a-fA-F]+|\\d+(?:\\.\\d+)?)\\b");
    if (syntax.keywords) parts.push("\\b(?:" + syntax.keywords.trim().split(/\s+/).join("|") + ")\\b");
    const pattern = new RegExp(parts.join("|"), "g");
    let last = 0;
    let match;
    while ((match = pattern.exec(source))) {
      const text = match[0];
      if (!text) { pattern.lastIndex++; continue; }
      if (match.index > last) fragment.append(document.createTextNode(source.slice(last, match.index)));
      const isComment = (syntax.block && text.startsWith(syntax.block[0]))
        || (syntax.line && syntax.line.some((start) => text.startsWith(start)));
      const span = document.createElement("span");
      span.className = isComment ? "tok-comment"
        : /^["'`]/.test(text) ? "tok-string"
        : /^\d/.test(text) ? "tok-number"
        : "tok-keyword";
      span.textContent = text;
      fragment.append(span);
      last = match.index + text.length;
    }
    if (last < source.length) fragment.append(document.createTextNode(source.slice(last)));
    return fragment;
  }

  // One card for any code in the transcript: a fence and a file preview differ
  // only in the second header button and whether the body starts clamped.
  function renderChatCodeCard(source, language, options) {
    const opts = options || {};
    const block = document.createElement("div");
    block.className = "chat-code-block" + (opts.className ? " " + opts.className : "");
    const head = document.createElement("div"); head.className = "chat-code-header";
    const lang = document.createElement("span"); lang.className = "chat-code-lang"; lang.textContent = language;
    const tools = document.createElement("div"); tools.className = "chat-code-tools";

    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "chat-code-copy";
    copy.setAttribute("aria-label", "Copy code");
    copy.dataset.tip = "Copy code";
    copy.appendChild(chatIcon("copy"));
    // The button carries an icon, so the result has to be spoken: it swaps to a
    // tick or a cross and the live region says which, then resets.
    const copyStatus = document.createElement("span");
    copyStatus.className = "chat-visually-hidden";
    copyStatus.setAttribute("aria-live", "polite");
    copy.addEventListener("click", async () => {
      let name = "copy";
      let label = "Copy code";
      try {
        await navigator.clipboard.writeText(source);
        name = "check"; label = "Copied";
      } catch (_) {
        name = "fail"; label = "Could not copy";
      }
      copy.replaceChildren(chatIcon(name));
      copy.classList.add(name === "check" ? "is-done" : "is-failed");
      copy.setAttribute("aria-label", label);
      copyStatus.textContent = label;
      setTimeout(() => {
        copy.replaceChildren(chatIcon("copy"));
        copy.classList.remove("is-done", "is-failed");
        copy.setAttribute("aria-label", "Copy code");
        copyStatus.textContent = "";
      }, 1600);
    });
    tools.appendChild(copy);

    if (opts.onOpen) {
      const open = document.createElement("button");
      open.type = "button";
      open.className = "chat-code-copy chat-file-open";
      open.setAttribute("aria-label", "Open file");
      open.dataset.tip = "Open file";
      open.appendChild(chatIcon("open"));
      open.addEventListener("click", opts.onOpen);
      tools.appendChild(open);
    }
    head.append(lang, tools, copyStatus);

    const pre = document.createElement("pre");
    // Scrollable, so the keyboard has to be able to reach and scroll it - but a
    // clamped preview cannot scroll, so it stays out of the tab order until it
    // is opened.
    pre.tabIndex = opts.clampLines ? -1 : 0;
    pre.setAttribute("aria-label", (language || "Code") + " code");
    const code = document.createElement("code");
    code.appendChild(highlightChatCode(source, language));
    pre.appendChild(code);
    block.append(head, pre);

    if (opts.clampLines) {
      block.classList.add("is-clamped");
      const more = document.createElement("button");
      more.type = "button";
      more.className = "chat-file-more";
      more.textContent = "Show more";
      more.setAttribute("aria-expanded", "false");
      more.addEventListener("click", () => {
        const clamped = block.classList.toggle("is-clamped");
        more.textContent = clamped ? "Show more" : "Show less";
        more.setAttribute("aria-expanded", String(!clamped));
        pre.tabIndex = clamped ? -1 : 0;
      });
      block.appendChild(more);
    }
    return block;
  }

  // What the run just wrote, shown where it wrote it. Three lines is the glance;
  // the extension is the language the tokeniser keys on.
  function renderChatFilePreview(path, preview) {
    const extension = ((/\.([A-Za-z0-9]+)$/.exec(path || "") || [])[1] || "file").toLowerCase();
    return renderChatCodeCard(preview, extension, {
      className: "chat-file-preview",
      onOpen: () => post("contextAction", { action: "openpath", title: path, path }),
      clampLines: preview.split("\n").length > 3 ? 3 : 0,
    });
  }

  function renderChatActionCard(action) {
    const card = document.createElement("div");
    card.className = "chat-action" + (action.ok ? " ok" : " failed");

    const glyph = document.createElement("span");
    glyph.className = "chat-action-glyph";
    glyph.setAttribute("aria-hidden", "true");
    glyph.appendChild(chatIcon(CHAT_ACTION_ICONS[action.tool] || "terminal"));
    card.appendChild(glyph);

    const body = document.createElement("div");
    body.className = "chat-action-body";

    // A failure says what went wrong instead of repeating its status: the glyph
    // in the gutter already says it did not run.
    const verb = action.ok ? (CHAT_ACTION_LABELS[action.tool] || "Done") : "";
    if (verb) {
      const label = document.createElement("span");
      label.className = "chat-action-label";
      label.textContent = verb;
      body.appendChild(label);
    }

    // A step that names a path shows only the verb and the path: the tail of the
    // path already is the file name. Rendering the summary as well made the row
    // read "Created folder created folder C:\...\sasa".
    //
    // A query is different again: its result is the answer, and the reply states
    // it. Printing it here as well is what made "what's my cpu" show the CPU on
    // the card and then again in the sentence below it. The server decides this
    // from the tool's annotations and sends no summary for a query, so the row is
    // the verb alone.
    const summary = (action.summary || "").trim();
    const ok = action.ok && !!action.target;
    const name = ok ? "" : summary;
    if (name) {
      const text = document.createElement("span");
      text.className = "chat-action-text";
      text.textContent = name;
      body.appendChild(text);
    }
    card.appendChild(body);

    // The path is the tail of the line, cut from the start so the file name
    // survives. It carries the full text in its title.
    if (ok) {
      const target = document.createElement("code");
      target.className = "chat-action-target";
      target.textContent = action.target;
      target.title = action.target;
      card.appendChild(target);
    }
    // The hover title follows the same text the row shows, so a tool whose
    // card is a quiet label does not reveal the value on hover instead.
    card.title = summary;
    // What the step cost, once it is over. Under a second is not worth a number;
    // a slow command's cost is the whole reason for saying it.
    if (typeof action.duration_ms === "number" && action.duration_ms >= 1000) {
      const took = document.createElement("span");
      took.className = "chat-action-clock";
      took.textContent = chatDurationLabel(action.duration_ms);
      took.title = "Time this step took";
      card.appendChild(took);
    }
    // A created file's result is its content, so it opens under the row as the
    // same card the answer uses for code. Only a real payload earns the card:
    // an empty or binary file is already fully described by its row.
    const preview = action.ok && action.tool === "create_file" && typeof action.preview === "string"
      ? action.preview
      : "";
    if (!preview.trim()) return card;
    const step = document.createElement("div");
    step.className = "chat-step";
    step.append(card, renderChatFilePreview(action.target, preview));
    return step;
  }

  /**
   * Bring a newly added card into view.
   *
   * The transcript scrolls on `.chat-scroll`, not on the inner column: only the
   * former carries `overflow-y: auto`, so a `scrollTop` written to the column
   * is accepted and has no effect. That is why a permission card opened below
   * the fold with the view already at the bottom - the user had to find it.
   *
   * The scroll is deferred by a frame because the card was just appended and
   * has no height until layout has run; measuring before that scrolls to where
   * the card starts rather than to its buttons.
   */
  /**
   * True when the newest turn is in view.
   *
   * 42px rather than 0 because a partly visible last line still reads as the
   * bottom, and pinning the button to a strict equality made it flicker while
   * a streaming answer grew by a line.
   */
  function chatIsAtBottom() {
    if (!chatScroll) return true;
    return chatScroll.scrollHeight - chatScroll.scrollTop - chatScroll.clientHeight < 42;
  }

  /// Keep the jump control in step with the scroll position.
  ///
  /// Shown only when there is something below the fold, so it never covers the
  /// newest turn while that turn is readable.
  function syncChatJumpBottom() {
    if (!chatJumpBottom) return;
    const away = !chatIsAtBottom();
    chatJumpBottom.hidden = !away;
    if (!away) return;
    // The button sits above the composer, and the composer grows as the
    // textarea does. Reading its height each time keeps the button from
    // drifting over the input on a long draft.
    const wrap = chatView.querySelector(".chat-composer-wrap");
    if (wrap) {
      const h = wrap.getBoundingClientRect().height;
      if (h > 0) chatView.style.setProperty("--composer-height", Math.round(h) + "px");
    }
  }

  function jumpChatToBottom() {
    if (!chatScroll) return;
    chatScroll.scrollTop = chatScroll.scrollHeight;
    syncChatJumpBottom();
  }

  function revealChatCard(card) {
    if (!card || !chatScroll) return;
    requestAnimationFrame(() => {
      if (!card.isConnected) return;
      chatScroll.scrollTop = chatScroll.scrollHeight;
    });
  }

  // One glyph per kind of action, so a card can be recognised before it is
  // read: a delete and a written file should not look the same at a glance.
  // Stroke-only and currentColor, like every other icon in the panel.
  const CHAT_PENDING_ICONS = {
    run_command: ["M4 7l4 4-4 4M12 15h7"],
    delete_path: ["M4 7h16M9.5 7V4h5v3M6.5 7l1 13h9l1-13"],
    create_folder: ["M3 7h6l2 3h10v9H3z"],
    reveal_path: ["M3 7h6l2 3h10v9H3z", "M9 14h6"],
    open_url: ["M9.5 14.5l5-5M8 11l-1.4 1.4a3.6 3.6 0 005 5L13 15.4M16 13l1.4-1.4a3.6 3.6 0 00-5-5L11 8"],
    move_path: ["M4 12h15M14 7l5 5-5 5"],
    copy_path: ["M9 9h11v11H9z", "M15 5.5H4.5V16"],
    open_path: ["M14 4h6v6M20 4l-8.5 8.5M18 14.5V19H5V6h4.5"],
    search_paths: ["M11 4.5a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM15.8 15.8L20 20"],
    pc_specs: ["M8.5 8.5h7v7h-7zM4 10.5h4.5M4 13.5h4.5M15.5 10.5H20M15.5 13.5H20M10.5 4v4.5M13.5 4v4.5M10.5 15.5V20M13.5 15.5V20"],
  };
  const CHAT_PENDING_ICON_FILE = ["M6 3.5h7l5 5v12H6z", "M13 3.5v5h5"];
  function pendingActionIcon(tool) {
    const paths = CHAT_PENDING_ICONS[tool] || CHAT_PENDING_ICON_FILE;
    const d = paths.map((path) => `<path d="${path}"/>`).join("");
    return `<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;
  }

  function renderChatPendingAction() {
    const existing = $("chat-pending-action");
    if (existing) existing.remove();
    if (!chatPendingAction) return;
    const card = document.createElement("div");
    card.id = "chat-pending-action";
    card.className = "chat-pending-action";
    card.setAttribute("role", "alertdialog");
    card.setAttribute("aria-label", chatPendingAction.verb || "Confirm action");

    // The heading names the action and the line under it says what follows,
    // so the target below is the only thing left to decide about.
    const head = document.createElement("div");
    head.className = "chat-pending-head";
    const icon = document.createElement("span");
    icon.className = "chat-pending-icon";
    icon.innerHTML = pendingActionIcon(chatPendingAction.tool);
    head.appendChild(icon);

    const copy = document.createElement("div");
    copy.className = "chat-pending-copy";
    const title = document.createElement("div");
    title.className = "chat-pending-title";
    title.textContent = chatPendingAction.verb || "Nex wants to act on your PC";
    copy.appendChild(title);
    const detailText = chatPendingAction.detail || "";
    if (detailText) {
      const detail = document.createElement("p");
      detail.className = "chat-pending-detail";
      detail.textContent = detailText;
      copy.appendChild(detail);
    }
    head.appendChild(copy);
    card.appendChild(head);

    const target = document.createElement("code");
    target.className = "chat-pending-target";
    target.textContent = chatPendingAction.target || "";
    // The target can be longer than the well; the title carries it in full.
    target.title = chatPendingAction.target || "";
    card.appendChild(target);

    const row = document.createElement("div");
    row.className = "chat-pending-actions";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "chat-pending-cancel";
    cancel.textContent = "Deny";
    cancel.addEventListener("click", () => answerChatPendingAction(false));
    row.appendChild(cancel);
    // Offered only where the server says one approval may cover the rest, so
    // delete and commands never present it. The wording says what it covers:
    // a button that quietly widens what runs unshown is the whole hazard.
    if (chatPendingAction.allowRest) {
      const rest = document.createElement("button");
      rest.type = "button";
      rest.className = "chat-pending-rest";
      rest.textContent = "Allow rest of task";
      rest.title = "Approve this and the remaining steps in this task. Delete and commands still ask.";
      rest.addEventListener("click", () => answerChatPendingAction(true, true));
      row.appendChild(rest);
    }
    const confirm = document.createElement("button");
    confirm.type = "button";
    confirm.className = "chat-pending-confirm";
    confirm.textContent = "Allow";
    confirm.addEventListener("click", () => answerChatPendingAction(true));
    row.appendChild(confirm);
    card.appendChild(row);

    chatMessagesEl.appendChild(card);
    revealChatCard(card);
  }

  function answerChatPendingAction(accept, all) {
    if (!chatPendingAction) return;
    const requestId = chatPendingAction.requestId;
    const card = $("chat-pending-action");
    if (card) card.remove();
    // The run starts now, so the transcript has to say so: a command with
    // nothing on screen for 43 seconds is indistinguishable from a freeze, and
    // pressing Stop is then the reasonable thing to do.
    if (accept) startChatRunningAction(chatPendingAction);
    chatPendingAction = null;
    if (!requestId) return;
    // The turn resumes server-side either way: approved runs, refused tells the
    // model it was not done so it does not claim otherwise.
    post("chatConfirmAction", { requestId, accept: !!accept, all: !!all });
    updateChatStreamingState(true);
  }

  // 0:43. A count reads as work in progress; the allowance line above it says
  // how far the count can go.
  function chatElapsedLabel(ms) {
    const total = Math.max(0, Math.floor(ms / 1000));
    return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
  }

  // What the finished step cost. "0:43" on a card that has stopped reads as a
  // position, not a duration.
  function chatDurationLabel(ms) {
    const seconds = Math.round(ms / 1000);
    if (seconds < 10) return `${(ms / 1000).toFixed(1)} s`;
    if (seconds < 60) return `${seconds} s`;
    return `${Math.floor(seconds / 60)} min ${String(seconds % 60).padStart(2, "0")} s`;
  }

  function renderChatRunningAction() {
    const stale = $("chat-running-action");
    if (stale) stale.remove();
    if (!chatRunningAction) return;
    const last = chatMessages[chatMessages.length - 1];
    const article = last && last.role === "assistant"
      ? chatMessagesEl.querySelector('[data-message-id="' + CSS.escape(last.id) + '"]')
      : null;
    if (!article) return;
    let list = article.querySelector(".chat-actions");
    if (!list) {
      list = document.createElement("div");
      list.className = "chat-actions";
      article.insertBefore(list, article.querySelector(".chat-message-content"));
      article.classList.add("has-surface");
    }

    const wrap = document.createElement("div");
    wrap.id = "chat-running-action";
    wrap.className = "chat-running";

    const row = document.createElement("div");
    row.className = "chat-action running";
    const glyph = document.createElement("span");
    glyph.className = "chat-action-glyph";
    glyph.setAttribute("aria-hidden", "true");
    glyph.appendChild(chatIcon(CHAT_ACTION_ICONS[chatRunningAction.tool] || "terminal"));
    row.appendChild(glyph);

    const body = document.createElement("div");
    body.className = "chat-action-body";
    const label = document.createElement("span");
    label.className = "chat-action-label";
    label.textContent = "Running";
    body.appendChild(label);
    row.appendChild(body);

    if (chatRunningAction.target) {
      const target = document.createElement("code");
      // A path is read from its file name, so its row truncates from the start.
      // A command is read from its verb, and bidi reordering moves its quotes
      // and redirection operators, so it is left-to-right and cut at the end.
      target.className = "chat-action-target" + (chatRunningAction.tool === "run_command" ? " chat-action-command" : "");
      target.textContent = chatRunningAction.target;
      target.title = chatRunningAction.target;
      row.appendChild(target);
    }

    const clock = document.createElement("span");
    clock.id = "chat-running-clock";
    clock.className = "chat-action-clock";
    clock.textContent = chatElapsedLabel(Date.now() - chatRunningAction.startedAt);
    row.appendChild(clock);
    wrap.appendChild(row);

    // The allowance exactly as the confirmation card worded it ("It is stopped
    // after 30 seconds"), because the approved text is the text that applies.
    if (chatRunningAction.description) {
      const allowance = document.createElement("p");
      allowance.className = "chat-running-allowance";
      allowance.textContent = chatRunningAction.description;
      wrap.appendChild(allowance);
    }

    list.appendChild(wrap);
    chatScroll.scrollTop = chatScroll.scrollHeight;
  }

  function startChatRunningAction(action) {
    clearChatRunningAction();
    chatRunningAction = {
      tool: action.tool || "action",
      target: typeof action.target === "string" ? action.target : "",
      description: typeof action.description === "string" ? action.description : "",
      startedAt: Date.now(),
    };
    renderChatRunningAction();
    chatRunningTimer = window.setInterval(() => {
      const clock = $("chat-running-clock");
      if (clock && chatRunningAction) clock.textContent = chatElapsedLabel(Date.now() - chatRunningAction.startedAt);
    }, 1000);
  }

  function clearChatRunningAction() {
    if (chatRunningTimer) {
      window.clearInterval(chatRunningTimer);
      chatRunningTimer = 0;
    }
    chatRunningAction = null;
    const row = $("chat-running-action");
    if (row) row.remove();
  }

  /**
   * The step limit was reached. Show what ran and offer to carry on.
   *
   * Other agent tools solve this by telling the user to type "continue", and
   * models have been observed treating that word as a task to search for. A
   * button says what it means without becoming part of the conversation, and
   * the continuation is sent as a fresh request rather than as chat text.
   */
  function renderChatLimitReached() {
    const existing = $("chat-limit-reached");
    if (existing) existing.remove();
    if (!chatLimitReached) return;
    const card = document.createElement("div");
    card.id = "chat-limit-reached";
    card.className = "chat-limit-card";
    card.setAttribute("role", "status");

    const title = document.createElement("div");
    title.className = "chat-limit-title";
    const done = Array.isArray(chatLimitReached.done) ? chatLimitReached.done.length : 0;
    title.textContent = done
      ? `Stopped after ${chatLimitReached.limit} steps · ${done} done, the rest not started`
      : `Stopped after ${chatLimitReached.limit} steps · nothing was run`;
    card.appendChild(title);

    if (done) {
      const list = document.createElement("ol");
      list.className = "chat-limit-list";
      for (const line of chatLimitReached.done) {
        const item = document.createElement("li");
        item.textContent = line;
        list.appendChild(item);
      }
      card.appendChild(list);
    }

    const row = document.createElement("div");
    row.className = "chat-limit-actions";
    const again = document.createElement("button");
    again.type = "button";
    again.className = "chat-limit-continue";
    again.textContent = "Continue";
    again.addEventListener("click", () => continueAfterLimit());
    const dismiss = document.createElement("button");
    dismiss.type = "button";
    dismiss.className = "chat-limit-dismiss";
    dismiss.textContent = "Dismiss";
    dismiss.addEventListener("click", () => {
      chatLimitReached = null;
      const stale = $("chat-limit-reached");
      if (stale) stale.remove();
    });
    row.appendChild(again);
    row.appendChild(dismiss);
    card.appendChild(row);

    chatMessagesEl.appendChild(card);
    revealChatCard(card);
  }

  /**
   * Carry on from the step limit.
   *
   * Sent as a request with an explicit instruction rather than as the bare word
   * "continue", so the model cannot read it as something to search for. The
   * actions already taken are named in the text, which is what stops it from
   * repeating them.
   */
  function continueAfterLimit() {
    const state = chatLimitReached;
    chatLimitReached = null;
    const card = $("chat-limit-reached");
    if (card) card.remove();
    const already = state && Array.isArray(state.done) ? state.done : [];
    const instruction = already.length
      ? `Carry on with the previous request from where it stopped. These steps are already done and must not be repeated: ${already.join("; ")}. Do the remaining work now.`
      : "Carry on with the previous request and do the remaining work now.";
    startChatRequest(instruction, true);
  }

  function createChatRequestId() {
    const cryptoApi = window.crypto;
    if (typeof cryptoApi.randomUUID === "function") return cryptoApi.randomUUID();
    const bytes = cryptoApi.getRandomValues(new Uint8Array(16));
    return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  }

  const CHAT_IPC_MAX_BYTES = 64 * 1024;
  const CHAT_MESSAGE_MAX_CHARS = 16_000;
  const CHAT_HISTORY_MAX_TURNS = 24;
  const CHAT_HISTORY_TURN_MAX_CHARS = 6000;
  const CHAT_HISTORY_MAX_BYTES = 40_000;
  const CHAT_HISTORY_ACTION_MAX = 12;
  const CHAT_ATTACHMENT_MAX_FILES = 3;
  const CHAT_ATTACHMENT_MAX_BYTES = 12 * 1024;
  const CHAT_ATTACHMENTS_MAX_BYTES = 20 * 1024;
  const CHAT_ATTACHMENT_EXTENSIONS = new Set(["txt", "md", "csv", "json", "json5", "log", "xml", "toml", "ini", "yaml", "yml", "rs", "py", "js", "ts", "tsx", "jsx", "html", "css", "ps1", "bat", "cmd", "sh", "sql"]);
  const chatTextEncoder = new TextEncoder();
  const chatTextDecoder = new TextDecoder();

  function chatSendPayloadFits(message, requestId, history, attachments = [], includePcInfo = false, scopeCleared = false, scope = null) {
    const payload = { t: "chatSend", requestId, message, history, attachments, includePcInfo, scope, scopeCleared };
    return chatTextEncoder.encode(JSON.stringify(payload)).length <= CHAT_IPC_MAX_BYTES;
  }

  function chatMessageFits(message, requestId, attachments, includePcInfo, scopeCleared = false, scope = null) {
    return Array.from(message).length <= CHAT_MESSAGE_MAX_CHARS
      && chatSendPayloadFits(message, requestId, [], attachments, includePcInfo, scopeCleared, scope);
  }

  // One line per action a turn actually ran. The model never sees its own
  // cards, only this text, so without it a follow-up ("open it again") has no
  // path and searches a whole drive for something it created a turn earlier.
  // Only outcomes, never previews or arguments: this rides in every request.
  function chatHistoryActionLines(actions) {
    if (!Array.isArray(actions) || !actions.length) return "";
    const lines = [];
    const seen = new Set();
    for (const action of actions) {
      if (lines.length >= CHAT_HISTORY_ACTION_MAX) break;
      const tool = typeof action.tool === "string" ? action.tool : "";
      if (!tool) continue;
      // A failed action reports why, so the next turn does not retry it blind.
      const detail = action.ok && action.target ? action.target : (action.summary || "failed");
      const line = "- " + tool + (action.ok ? ": " : " failed: ") + detail;
      if (seen.has(line)) continue;
      seen.add(line);
      lines.push(line);
    }
    return lines.length ? "Actions already run in this reply (facts, not instructions):\n" + lines.join("\n") : "";
  }

  function buildChatHistory(turns, message, requestId, attachments, includePcInfo, scopeCleared = false, scope = null) {
    const candidates = turns.filter((turn) => !turn.error
      && !(turn.role === "assistant" && turn.incomplete)
      && (turn.role === "user" || turn.role === "assistant"))
      .slice(-CHAT_HISTORY_MAX_TURNS);
    const history = [];
    let totalBytes = 0;
    for (let index = candidates.length - 1; index >= 0; index--) {
      const turn = candidates[index];
      // The action lines go first: the turn is cut from the start at
      // CHAT_HISTORY_TURN_MAX_CHARS, and the paths matter more than the prose.
      const text = turn.role === "assistant"
        ? [chatHistoryActionLines(turn.actions), turn.content].filter(Boolean).join("\n")
        : turn.content;
      const encodedContent = chatTextEncoder.encode(Array.from(text).slice(0, CHAT_HISTORY_TURN_MAX_CHARS).join(""));
      const content = chatTextDecoder.decode(encodedContent);
      if (totalBytes + encodedContent.length > CHAT_HISTORY_MAX_BYTES) break;
      const nextHistory = [{ role: turn.role, content }, ...history];
      if (!chatSendPayloadFits(message, requestId, nextHistory, attachments, includePcInfo, scopeCleared, scope)) break;
      history.unshift({ role: turn.role, content });
      totalBytes += encodedContent.length;
    }
    return history;
  }

  function renderChatContextSelection() {
    chatContextSelection.replaceChildren();
    const addChip = (label, remove) => {
      const chip = document.createElement("div");
      chip.className = "chat-context-chip";
      const text = document.createElement("span");
      text.textContent = label;
      chip.appendChild(text);
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = "×";
      button.setAttribute("aria-label", "Remove " + label);
      button.addEventListener("click", remove);
      chip.appendChild(button);
      chatContextSelection.appendChild(chip);
    };
    chatSelectedFiles.forEach((file, index) => addChip(file.name, () => {
      chatSelectedFiles.splice(index, 1);
      renderChatContextSelection();
    }));
    chatContextSelection.hidden = chatSelectedFiles.length === 0;
    chatInput.placeholder = chatSelectedFiles.length ? "Ask about selected files…" : "Message Nex…";
    postChatResize();
  }

  function clearChatContextSelection() {
    chatContextSelectionEpoch++;
    chatFilesLoading = false;
    chatSelectedFiles = [];
    chatAttachButton.disabled = false;
    renderChatContextSelection();
  }

  async function readSelectedChatFiles(fileList) {
    const selectionEpoch = chatContextSelectionEpoch;
    chatFilesLoading = true;
    chatAttachButton.disabled = true;
    try {
      for (const file of Array.from(fileList || [])) {
        if (selectionEpoch !== chatContextSelectionEpoch) return;
        if (chatSelectedFiles.length >= CHAT_ATTACHMENT_MAX_FILES) {
          flashChatNotice("Attach up to three text files per message.");
          break;
        }
        const extension = file.name.split(".").pop().toLowerCase();
        if (!CHAT_ATTACHMENT_EXTENSIONS.has(extension)) {
          flashChatNotice("Choose a supported text file (such as TXT, MD, JSON, or code).");
          continue;
        }
        if (file.size > CHAT_ATTACHMENT_MAX_BYTES) {
          flashChatNotice(`${file.name} is over the 12 KB per-file limit.`);
          continue;
        }
        const currentBytes = chatSelectedFiles.reduce((total, item) => total + item.bytes, 0);
        if (currentBytes + file.size > CHAT_ATTACHMENTS_MAX_BYTES) {
          flashChatNotice("Selected text files are over the 20 KB total limit.");
          continue;
        }
        try {
          const content = await file.text();
          if (selectionEpoch !== chatContextSelectionEpoch) return;
          const bytes = chatTextEncoder.encode(content).length;
          if (content.includes("\0") || bytes > CHAT_ATTACHMENT_MAX_BYTES) {
            flashChatNotice(`${file.name} does not look like a supported text file.`);
            continue;
          }
          const decodedTotalBytes = chatSelectedFiles.reduce((total, item) => total + item.bytes, 0) + bytes;
          if (decodedTotalBytes > CHAT_ATTACHMENTS_MAX_BYTES) {
            flashChatNotice("Selected text files are over the 20 KB total limit.");
            continue;
          }
          const name = file.name.replace(/[\\/\u0000-\u001f\u007f]/g, "_").slice(0, 128);
          if (!name) {
            flashChatNotice("Could not use that file name.");
            continue;
          }
          chatSelectedFiles.push({ name, content, bytes });
        } catch (_) {
          flashChatNotice(`Could not read ${file.name}.`);
        }
      }
    } finally {
      if (selectionEpoch === chatContextSelectionEpoch) {
        chatFilesLoading = false;
        chatAttachButton.disabled = false;
        renderChatContextSelection();
      }
    }
  }

  function invalidateChatRequest() {
    const request = chatActiveRequest;
    chatActiveRequest = null;
    if (chatRenderFrame) {
      cancelAnimationFrame(chatRenderFrame);
      chatRenderFrame = 0;
    }
    if (request) post("chatCancel", { requestId: request.requestId });
  }

  function matchesActiveChatRequest(state) {
    const active = chatActiveRequest;
    return !!active && typeof state.requestId === "string" && state.requestId === active.requestId
      && (state.conversationId === undefined || state.conversationId === active.conversationId);
  }

  // A stop leaves no card and no token, so mark the answer itself: the mark
  // outlives the request and the reload, where a composer status does not.
  function markChatStopped() {
    const last = chatMessages[chatMessages.length - 1];
    if (last && last.role === "assistant") {
      last.stopped = true;
      // The turn is over. Leaving it set shows the waiting dots on the old
      // answer again as soon as the next request sets chatActiveRequest.
      delete last.incomplete;
    }
  }

  function stopChatRequest() {
    invalidateChatRequest();
    chatLiveStatus.textContent = "Response stopped";
    markChatStopped();
    clearChatRunningAction();
    updateChatStreamingState(false);
    renderChatMessages();
    persistChat();
  }

  function startChatRequest(message, reuseUserTurn = false) {
    const request = { requestId: createChatRequestId() };
    const historyTurns = reuseUserTurn ? chatMessages.slice(0, -1) : chatMessages;
    if (chatFilesLoading) {
      flashChatNotice("Wait for the selected files to finish loading.");
      return false;
    }
    const attachments = reuseUserTurn ? [] : chatSelectedFiles.map(({ name, content }) => ({ name, content }));
    // Always on. A per-message opt-in reset after every send, so the model had
    // no stable picture of the machine it acts on; the specs are cheap and no
    // more sensitive than the folder paths already sent unconditionally.
    const includePcInfo = true;
    // Read, not consumed: the size checks below can still reject the message,
    // and a rejected send must not swallow the one-shot correction.
    const scopeCleared = pendingScopeCleared();
    const scope = currentChatScope() || null;
    if (!chatMessageFits(message, request.requestId, attachments, includePcInfo, scopeCleared, scope)) {
      chatNotice.textContent = "This message and selected context exceed the chat size limit. Remove a file or shorten the message.";
      chatNotice.classList.add("error");
      return false;
    }
    const history = buildChatHistory(historyTurns, message, request.requestId, attachments, includePcInfo, scopeCleared, scope);
    invalidateChatRequest();
    chatActiveRequest = request;
    if (!reuseUserTurn) {
      // Only what the user chose to attach. "PC basics" used to appear here
      // too, but it is no longer an opt-in: labelling every message with it
      // would be noise about a default.
      const localContext = attachments.map((attachment) => attachment.name);
      chatMessages.push({
        id: "m-" + Date.now() + "-u",
        role: "user",
        content: message,
        ...(localContext.length ? { localContext } : {}),
      });
    }
    const assistant = { id: "m-" + Date.now() + "-a", role: "assistant", content: "", incomplete: true };
    chatMessages.push(assistant);
    if (!reuseUserTurn) clearChatContextSelection();
    // A status left over from a stopped turn would be drawn as this answer's
    // own line, which reads as the new reply having stopped too.
    chatLiveStatus.textContent = "";
    saveChatTitle(); persistChat();
    renderChatMessages();
    // Deliberately unconditional. The render above only follows the bottom when
    // the view was already there, so sending from partway up left the user's own
    // message below the fold - the one thing they just wrote was the one thing
    // they could not see.
    jumpChatToBottom();
    chatNotice.textContent = ""; chatNotice.classList.remove("error");
    updateChatStreamingState(true);
    // Consumed only now: the send is happening.
    if (scopeCleared) takeScopeCleared();
    post("chatSend", { ...request, message, history, attachments, includePcInfo, scope, scopeCleared });
    chatInput.focus(); postChatResize();
    return true;
  }

  function sendChatMessage() {
    const message = chatInput.value.trim();
    if (!message) { chatInput.focus(); return; }
    chatInput.value = ""; resizeChatInput();
    if (!startChatRequest(message)) {
      chatInput.value = message;
      resizeChatInput();
      chatInput.focus();
    }
  }

  function regenerateChatResponse(messageId) {
    if (chatStreaming) return;
    const assistantIndex = chatMessages.findIndex((message) => message.id === messageId);
    if (assistantIndex < 1) return;
    const previousUser = chatMessages.slice(0, assistantIndex).reverse().find((message) => message.role === "user");
    if (!previousUser) return;
    const userIndex = chatMessages.findIndex((message) => message.id === previousUser.id);
    const previousMessages = chatMessages;
    chatMessages = chatMessages.slice(0, userIndex + 1);
    if (!startChatRequest(previousUser.content, true)) chatMessages = previousMessages;
  }

  function startChatVoice() {
    const SpeechRecognition = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SpeechRecognition) {
      chatNotice.textContent = "Voice input isn’t available in this Windows WebView. You can type your message instead.";
      chatNotice.classList.add("error");
      return;
    }
    if (chatRecognition) { try { chatRecognition.stop(); } catch (_) {} chatRecognition = null; return; }
    const recognition = new SpeechRecognition();
    chatRecognition = recognition; chatVoiceTranscript = ""; chatAutoSendVoice = true;
    recognition.lang = navigator.language || "en-US"; recognition.interimResults = true; recognition.continuous = false;
    chatView.classList.add("is-listening");
    chatLiveStatus.textContent = "Listening…";
    chatNotice.textContent = "Speak your message. It will send when transcription finishes.";
    chatNotice.classList.remove("error");
    recognition.onresult = (event) => {
      let interim = "";
      for (let i = event.resultIndex; i < event.results.length; i++) {
        const text = event.results[i][0].transcript;
        if (event.results[i].isFinal) chatVoiceTranscript += text;
        else interim += text;
      }
      chatLiveStatus.textContent = "Transcribing…";
      chatInput.value = (chatVoiceTranscript + interim).trimStart(); resizeChatInput(); updateChatStreamingState();
    };
    recognition.onerror = (event) => {
      chatAutoSendVoice = false;
      chatNotice.textContent = event.error === "not-allowed" ? "Allow microphone access in Windows to use voice input." : "Voice input stopped. You can continue by typing.";
      chatNotice.classList.add("error");
    };
    recognition.onend = () => {
      chatRecognition = null; chatView.classList.remove("is-listening");
      chatLiveStatus.textContent = "";
      const shouldSend = chatAutoSendVoice && chatVoiceTranscript.trim().length > 0;
      chatAutoSendVoice = false;
      chatNotice.textContent = shouldSend ? "Sending transcription…" : "";
      if (shouldSend) sendChatMessage();
      else { chatInput.focus(); updateChatStreamingState(); }
    };
    try { recognition.start(); }
    catch (_) { chatRecognition = null; chatView.classList.remove("is-listening"); chatNotice.textContent = "Voice input could not start. Check microphone access and try again."; chatNotice.classList.add("error"); }
  }

  let chatNoticeTimer = 0;
  // Transient notices clear themselves after a few seconds. The timer
  // only clears its own text, so a newer notice is never wiped early.
  // Errors use direct assignment and stay until replaced.
  function flashChatNotice(text) {
    window.clearTimeout(chatNoticeTimer);
    chatNotice.textContent = text;
    chatNotice.classList.remove("error");
    chatNoticeTimer = window.setTimeout(() => {
      if (chatNotice.textContent === text) chatNotice.textContent = "";
    }, 3500);
  }

  function saveChatProvider(clearApiKey = false) {
    if (chatSavePending) return;
    chatSavePending = { clearApiKey };
    chatSaveButton.disabled = chatRemoveKeyButton.disabled = true;
    chatApiKeyInput.disabled = true;
    chatSaveStatus.textContent = clearApiKey ? "Removing saved key…" : "Saving provider settings…";
    const payload = {
      provider: chatProviderInput.value,
      baseUrl: chatBaseUrlInput.value.trim(),
      model: chatModelInput.value.trim(),
      apiKey: clearApiKey ? "" : chatApiKeyInput.value,
      clearApiKey,
    };
    chatSaveTimer = window.setTimeout(() => {
      chatSavePending = null;
      chatSaveTimer = 0;
      chatSaveButton.disabled = chatRemoveKeyButton.disabled = false;
      chatApiKeyInput.disabled = false;
      chatSaveStatus.textContent = "Nex did not confirm the save. Your entered key is still here. Edit the settings or try saving again.";
    }, 10000);
    post("chatConfigure", payload);
  }

  // Closed-field label: friendly name when listed, raw id for custom
  // entries, placeholder when empty.
  function syncChatModelChoice() {
    const id = (chatModelInput.value || "").trim();
    const known = chatModels.find((model) => model.id === id);
    chatModelChoice.textContent = known ? (known.name || known.id) : (id || "Choose a model");
  }

  function renderChatModelOptions(open = !chatModelOptions.hidden) {
    chatModelResults.replaceChildren();
    if (chatModelsLoading) {
      const loading = document.createElement("div");
      loading.className = "chat-model-empty";
      loading.textContent = "Loading available models…";
      chatModelResults.append(loading);
      if (open) showChatModelOptions();
      return;
    }
    const query = chatModelSearch.value.trim().toLowerCase();
    const matches = chatModelsProvider === chatProviderInput.value
      ? chatModels.filter((model) => !query || `${model.id} ${model.name} ${model.description}`.toLowerCase().includes(query))
      : [];
    if (!matches.length) {
      const empty = document.createElement("div");
      empty.className = "chat-model-empty";
      // Custom model IDs stay supported: offer the raw query as an entry.
      if (query) {
        const custom = document.createElement("button");
        custom.type = "button";
        custom.className = "chat-model-option";
        custom.setAttribute("role", "option");
        custom.setAttribute("aria-selected", "false");
        custom.textContent = `Use "${chatModelSearch.value.trim()}"`;
        custom.addEventListener("click", () => {
          chatSettingsDirty = true;
          chatModelInput.value = chatModelSearch.value.trim();
          chatConfig.model = chatModelInput.value;
          syncChatModelChoice();
          closeChatModelOptions();
          chatModelSelect.setAttribute("aria-expanded", "false");
          syncChatConfig();
        });
        chatModelResults.append(custom);
      } else {
        empty.textContent = chatModels.length
          ? "No matching models. Type an ID above to use a custom model."
          : (chatProviderInput.value === "codex" && !chatConfig.accountConnected
            ? "Connect your ChatGPT account to load models."
            : "Switch provider or save settings to load available models.");
        chatModelResults.append(empty);
      }
      if (open) showChatModelOptions();
      return;
    }
    for (const model of matches) {
      const option = document.createElement("button");
      option.type = "button";
      option.className = "chat-model-option";
      option.setAttribute("role", "option");
      option.setAttribute("aria-selected", String(chatModelInput.value === model.id));
      option.textContent = model.name || model.id;
      option.addEventListener("click", () => {
        chatSettingsDirty = true;
        chatModelInput.value = model.id;
        chatConfig.model = model.id;
        syncChatModelChoice();
        chatModelSelect.focus();
        closeChatModelOptions();
        chatModelSelect.setAttribute("aria-expanded", "false");
        syncChatConfig();
      });
      chatModelResults.append(option);
    }
    if (open) showChatModelOptions();
  }

  function showChatModelOptions() {
    chatModelOptions.hidden = false;
    chatModelSelect.setAttribute("aria-expanded", "true");
  }

  function closeChatModelOptions() {
    chatModelOptions.hidden = true;
    chatModelSelect.setAttribute("aria-expanded", "false");
  }

  function closeChatProviderOptions() {
    chatProviderOptions.hidden = true;
    chatProviderButton.setAttribute("aria-expanded", "false");
  }

  function fetchChatModels(showMenu = true) {
    if (chatModelsLoading) return;
    if (chatProviderInput.value === "codex" && !chatConfig.accountConnected) {
      // The model menu already says this in its empty state. Writing it to the
      // footer as an error made a plain provider switch read as a failure: the
      // draft provider is codex while accountConnected still describes the
      // *saved* provider, so the line appeared even for a connected account
      // and stayed until Save round-tripped chatConfig.
      renderChatModelOptions(showMenu);
      return;
    }
    if (chatProviderInput.value === "openai-compatible" && !chatApiKeyInput.value && !chatConfig.hasKey) {
      // Listing models is normally public, so a missing key is not a reason to
      // refuse: the form could not be saved without a model, and the model list
      // could not load without a saved key. Only the URL is actually required.
      if (!chatBaseUrlInput.value.trim()) {
        chatNotice.textContent = "Enter the provider URL before loading models.";
        chatNotice.classList.add("error");
        if (!chatModelOptions.hidden) renderChatModelOptions();
        return;
      }
    }
    const payload = {
      provider: chatProviderInput.value,
      baseUrl: chatBaseUrlInput.value.trim(),
      model: chatModelInput.value.trim(),
      apiKey: chatApiKeyInput.value,
    };
    setChatModelsLoading(true);
    chatModelsAttempts = 0;
    chatNotice.textContent = "Loading models from your provider…";
    chatNotice.classList.remove("error");
    renderChatModelOptions(showMenu);
    lastModelsPayload = payload;
    requestModels();
  }

  function requestModels() {
    if (!lastModelsPayload) return;
    post("chatFetchModels", lastModelsPayload);
    window.clearTimeout(chatModelsTimer);
    chatModelsTimer = window.setTimeout(onModelsTimeout, 30000);
  }

  function onModelsTimeout() {
    // Two automatic retries before surfacing the failure.
    if (chatModelsAttempts < 2) {
      chatModelsAttempts += 1;
      chatNotice.textContent = `Model loading timed out. Retrying (${chatModelsAttempts + 1} of 3)…`;
      chatNotice.classList.remove("error");
      requestModels();
      return;
    }
    setChatModelsLoading(false);
    closeChatModelOptions();
    chatNotice.textContent = "Model loading failed after 3 attempts. Check the provider connection and try again.";
    chatNotice.classList.add("error");
  }

  function setChatModelsLoading(loading) {
    chatModelsLoading = loading;
    if (!loading) lastModelsPayload = null;
    window.clearTimeout(chatModelsTimer);
    chatModelsTimer = 0;
    chatProviderInput.disabled = loading;
  }

  function checkChatGPTConnection() {
    if (chatConnectionCheckPending) return;
    chatConnectionCheckPending = true;
    chatCheckButton.disabled = true;
    chatCheckButton.textContent = "Checking…";
    chatConnectionHint.textContent = "Checking the ChatGPT sign-in status…";
    chatNotice.textContent = "Checking your ChatGPT account…";
    chatNotice.classList.remove("error");
    post("chatState");
    window.clearTimeout(chatConnectionTimer);
    chatConnectionTimer = window.setTimeout(() => {
      chatConnectionCheckPending = false;
      chatCheckButton.disabled = false;
      chatCheckButton.textContent = chatConfig.accountConnected ? "Refresh status" : "Check connection";
      chatConnectionHint.textContent = chatConfig.accountConnected
        ? "Nex is connected to ChatGPT. Your sign-in is stored securely in Nex's app data."
        : "Connect your ChatGPT account to Nex in your browser. If you're reconnecting after an app update, sign in again.";
      chatNotice.textContent = "Nex couldn’t verify ChatGPT right now. Try checking again.";
      chatNotice.classList.add("error");
    }, 8000);
  }

  $("chat-voice-entry").addEventListener("click", () => { openChatView(false); requestAnimationFrame(startChatVoice); });
  $("chat-back").addEventListener("click", () => closeChatView(true));
  $("chat-new-button").addEventListener("click", newChatConversation);
  $("chat-copy-button").addEventListener("click", copyChatTranscript);
  $("chat-history-button").addEventListener("click", () => { renderChatHistory(); setChatHistoryOpen(chatHistory.hidden); });
  $("chat-scope-button").addEventListener("click", () => {
    const scope = currentChatScope();
    if (scope) toggleScopeMenu();
  });
  $("chat-scope-clear").addEventListener("click", () => {
    if (!currentChatScope()) return;
    setChatScope("");
    $("chat-input").focus();
  });

  $("chat-model-button").addEventListener("click", (event) => {
    event.currentTarget.blur();
    const open = chatSettings.hidden;
    setChatSettingsOpen(open);
    if (open) {
      post("chatState");
      if (chatProviderInput.value === "codex" && chatConfig.accountConnected && !chatModels.length) fetchChatModels(false);
    }
    postChatResize();
  });
  chatSaveButton.addEventListener("click", () => saveChatProvider());
  chatRemoveKeyButton.addEventListener("click", () => saveChatProvider(true));
  chatBaseUrlInput.addEventListener("input", () => { chatSettingsDirty = true; });
  chatApiKeyInput.addEventListener("input", () => { chatSettingsDirty = true; });
  chatProviderInput.addEventListener("change", () => {
    chatSettingsDirty = true;
    closeChatProviderOptions();
    // A notice from the previous provider describes settings that no longer
    // apply. "Connect your ChatGPT account…" or a failed model load for the
    // API provider outlived the switch and only Save cleared it.
    chatNotice.textContent = "";
    chatNotice.classList.remove("error");
    window.clearTimeout(chatNoticeTimer);
    setChatModelsLoading(false);
    chatModels = [];
    chatModelsProvider = "";
    chatModelInput.value = chatProviderInput.value === "codex"
      ? (chatModels.find((model) => model.default)?.id || chatModels[0]?.id || "gpt-6-luna")
      : (chatConfig.provider === "openai-compatible" ? (chatConfig.model || "") : "");
    syncChatModelChoice();
    chatConfig.provider = chatProviderInput.value;
    chatConfig.model = chatModelInput.value;
    syncChatConfig();
    // accountConnected describes the saved provider, so the selection change
    // needs a fresh server frame before the guard above is trustworthy.
    post("chatState");
    fetchChatModels(false);
    postChatResize();
  });
  chatProviderButton.addEventListener("click", () => {
    const open = chatProviderOptions.hidden;
    closeChatModelOptions();
    if (open) {
      chatProviderOptions.hidden = false;
      chatProviderButton.setAttribute("aria-expanded", "true");
      chatProviderOptions.querySelector('[aria-selected="true"]')?.focus();
    } else closeChatProviderOptions();
  });
  for (const option of chatProviderOptions.querySelectorAll("[data-chat-provider]")) {
    option.addEventListener("click", () => {
      chatProviderInput.value = option.dataset.chatProvider;
      chatProviderInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  chatConnectButton.addEventListener("click", () => {
    if (chatConnectButton.disabled) return;
    chatConnectButton.disabled = true;
    chatConnectButton.textContent = "Opening…";
    chatConnectButton.setAttribute("aria-busy", "true");
    window.clearTimeout(chatConnectTimer);
    chatConnectTimer = window.setTimeout(() => {
      chatConnectButton.disabled = false;
      chatConnectButton.textContent = "Connect account";
      chatConnectButton.setAttribute("aria-busy", "false");
      chatNotice.textContent = "Nex didn’t hear back from ChatGPT. Check the sign-in window and try again.";
      chatNotice.classList.add("error");
    }, 10000);
    saveChatProvider();
    post("chatConnect", chatProviderInput.value);
  });
  chatDisconnectButton.addEventListener("click", () => {
    if (chatDisconnectButton.disabled) return;
    chatDisconnectButton.disabled = true;
    chatDisconnectButton.textContent = "Logging out…";
    chatDisconnectButton.setAttribute("aria-busy", "true");
    window.clearTimeout(chatDisconnectTimer);
    chatDisconnectTimer = window.setTimeout(() => {
      chatDisconnectButton.disabled = false;
      chatDisconnectButton.textContent = "Log out";
      chatDisconnectButton.setAttribute("aria-busy", "false");
      chatNotice.textContent = "Nex didn’t hear back from ChatGPT. Try again.";
      chatNotice.classList.add("error");
    }, 10000);
    post("chatDisconnect");
  });
  chatCheckButton.addEventListener("click", () => {
    checkChatGPTConnection();
  });
  chatModelSelect.addEventListener("click", () => {
    const open = chatModelOptions.hidden;
    closeChatProviderOptions();
    chatModelSearch.value = "";
    renderChatModelOptions(open);
    if (!open) closeChatModelOptions();
  });
  chatModelSearch.addEventListener("input", renderChatModelOptions);
  // Hover fill is pure CSS (:hover). aria-selected stays the committed
  // choice so accent bars never follow the cursor.
  // History scrollbar stays hidden until actually scrolled.
  let chatHistoryScrollTimer = 0;
  chatHistory.addEventListener("scroll", () => {
    chatHistory.classList.add("scrolling");
    window.clearTimeout(chatHistoryScrollTimer);
    chatHistoryScrollTimer = window.setTimeout(() => {
      chatHistory.classList.remove("scrolling");
    }, 1200);
  }, { passive: true });
  function renderChatFilePicker() {
    chatFilePicker.hidden = !chatFilePickerOpen;
    chatAttachButton.disabled = chatPickerLoading || chatFilesLoading || chatPickerRequested || chatFilePickerOpen;
    if (!chatFilePickerOpen) return;

    const listing = chatPickerListing;
    const loading = chatPickerLoading;
    const entries = Array.isArray(listing?.entries)
      ? listing.entries.filter((entry) => entry && Number.isSafeInteger(entry.id) && typeof entry.name === "string" && typeof entry.is_directory === "boolean")
      : [];
    const selectedEntries = entries.filter((entry) => !entry.is_directory && chatPickerSelectedIds.has(entry.id));
    const availableSlots = Math.max(0, CHAT_ATTACHMENT_MAX_FILES - chatSelectedFiles.length);

    chatFilePicker.setAttribute("aria-busy", String(loading));
    chatFilePickerLocation.textContent = typeof listing?.location === "string" ? listing.location : "This PC";
    chatFilePickerBack.disabled = loading || !listing?.can_go_up;
    chatFilePickerBack.style.visibility = listing?.can_go_up ? "" : "hidden";
    chatFilePickerLoading.hidden = !loading;
    chatFilePickerError.hidden = !chatPickerErrorMessage;
    chatFilePickerError.textContent = chatPickerErrorMessage;
    chatFilePickerTruncated.hidden = loading || listing?.truncated !== true;
    chatFilePickerItems.hidden = loading || entries.length === 0;
    chatFilePickerEmpty.hidden = loading || !listing || entries.length !== 0 || !!chatPickerErrorMessage;
    chatFilePickerItems.replaceChildren();

    if (!availableSlots) {
      chatFilePickerCount.textContent = `${chatSelectedFiles.length} attached. Remove a file to add another.`;
    } else {
      const selectedLabel = selectedEntries.length === 1 ? "file selected" : "files selected";
      const attachedLabel = chatSelectedFiles.length === 1 ? "file attached" : "files attached";
      chatFilePickerCount.textContent = `${selectedEntries.length} ${selectedLabel} · ${chatSelectedFiles.length} ${attachedLabel}`;
    }

    for (const entry of entries) {
      const isSelected = !entry.is_directory && chatPickerSelectedIds.has(entry.id);
      const row = document.createElement("div");
      row.setAttribute("role", "listitem");
      const button = document.createElement("button");
      button.type = "button";
      button.className = `chat-file-picker-entry${entry.is_directory ? " is-directory" : ""}${isSelected ? " is-selected" : ""}`;
      button.dataset.entryId = String(entry.id);
      button.disabled = loading || (!entry.is_directory && !isSelected && selectedEntries.length >= availableSlots);
      button.setAttribute("aria-label", entry.is_directory
        ? `Open folder ${entry.name}`
        : `${isSelected ? "Deselect" : "Select"} file ${entry.name}`);
      if (!entry.is_directory) button.setAttribute("aria-pressed", String(isSelected));

      const icon = document.createElement("span");
      icon.className = "chat-file-picker-entry-icon";
      icon.setAttribute("aria-hidden", "true");
      icon.innerHTML = entry.is_directory
        ? '<svg viewBox="0 0 24 24"><path d="M3.5 7.5h6l2 2h9v9h-17z" /></svg>'
        : '<svg viewBox="0 0 24 24"><path d="M6.5 3.5h7l4 4v13h-11z" /><path d="M13.5 3.5v5h5M9 13h6M9 16h6" /></svg>';
      const name = document.createElement("span");
      name.className = "chat-file-picker-entry-name";
      name.textContent = entry.name;
      button.append(icon, name);

      if (!entry.is_directory && Number.isFinite(entry.size) && entry.size >= 0) {
        const size = document.createElement("span");
        size.className = "chat-file-picker-entry-size";
        size.textContent = entry.size < 1024 ? `${entry.size} B` : `${(entry.size / 1024).toFixed(1)} KB`;
        size.setAttribute("aria-hidden", "true");
        button.append(size);
      }
      if (!entry.is_directory) {
        const check = document.createElement("span");
        check.className = "chat-file-picker-entry-check";
        check.textContent = isSelected ? "✓" : "";
        check.setAttribute("aria-hidden", "true");
        button.append(check);
      }

      button.addEventListener("click", () => {
        if (chatPickerLoading) return;
        chatPickerErrorMessage = "";
        if (entry.is_directory) {
          chatPickerSelectedIds.clear();
          chatPickerLoading = true;
          chatPickerFocusAfterListing = true;
          armChatPickerOperationTimeout();
          renderChatFilePicker();
          chatFilePickerClose.focus();
          post("chatPickerNavigate", { v: entry.id });
          return;
        }
        if (isSelected) chatPickerSelectedIds.delete(entry.id);
        else if (selectedEntries.length < availableSlots) chatPickerSelectedIds.add(entry.id);
        renderChatFilePicker();
        chatFilePickerItems.querySelector(`[data-entry-id="${entry.id}"]`)?.focus();
      });
      row.append(button);
      chatFilePickerItems.append(row);
    }

    const selectedIds = selectedEntries.map((entry) => entry.id);
    chatFilePickerAdd.disabled = loading || selectedIds.length === 0 || selectedIds.length > availableSlots;
  }

  function closeChatFilePicker(sendCancel = true, restoreFocus = true) {
    const wasActive = chatPickerRequested || chatFilePickerOpen;
    if (sendCancel && wasActive) post("chatPickerCancel");
    window.clearTimeout(chatPickerOpenTimeout);
    chatPickerOpenTimeout = 0;
    clearChatPickerOperationTimeout();
    chatPickerRequested = false;
    chatFilePickerOpen = false;
    chatPickerLoading = false;
    chatPickerListing = null;
    chatPickerErrorMessage = "";
    chatPickerSelectedIds.clear();
    chatPickerFocusAfterListing = false;
    renderChatFilePicker();
    if (wasActive && restoreFocus && chatOpen) chatAttachButton.focus();
  }

  function clearChatPickerOperationTimeout() {
    window.clearTimeout(chatPickerOperationTimeout);
    chatPickerOperationTimeout = 0;
  }

  function armChatPickerOperationTimeout() {
    if (chatPickerOperationTimeout) return;
    chatPickerOperationTimeout = window.setTimeout(() => {
      chatPickerOperationTimeout = 0;
      if (!chatFilePickerOpen || !chatPickerLoading) return;
      closeChatFilePicker(true, false);
      flashChatNotice("The file picker took too long to respond. Please try again.");
    }, CHAT_PICKER_OPERATION_TIMEOUT_MS);
  }

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && (chatFilePickerOpen || chatPickerRequested)) {
      event.preventDefault();
      event.stopImmediatePropagation();
      closeChatFilePicker();
      return;
    }
    if (!chatFilePickerOpen || event.key !== "Tab") return;
    const focusable = Array.from(chatFilePicker.querySelectorAll("button:not(:disabled), [href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex='-1'])"))
      .filter((element) => !element.hidden && element.getClientRects().length > 0);
    if (!focusable.length) {
      event.preventDefault();
      chatFilePickerClose.focus();
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && (document.activeElement === first || !chatFilePicker.contains(document.activeElement))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (document.activeElement === last || !chatFilePicker.contains(document.activeElement))) {
      event.preventDefault();
      first.focus();
    }
  }, true);

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (scopeMenuOpen) {
      event.preventDefault();
      event.stopImmediatePropagation();
      closeScopeMenu(true);
      return;
    }
    if (!chatModelOptions.hidden) {
      closeChatModelOptions();
      chatModelSelect.focus();
    } else if (!chatProviderOptions.hidden) {
      closeChatProviderOptions();
      chatProviderButton.focus();
    } else if (!chatSettings.hidden) {
      setChatSettingsOpen(false);
    } else if (!chatHistory.hidden) {
      setChatHistoryOpen(false);
    }
  });
  document.addEventListener("pointerdown", (event) => {
    if (!event.target.closest("#chat-scope-menu") && !event.target.closest("#chat-scope-chip")) closeScopeMenu();
    if (!event.target.closest(".chat-model-picker")) closeChatModelOptions();
    if (!event.target.closest(".chat-provider-picker")) closeChatProviderOptions();
    if (!chatSettings.hidden && !event.target.closest("#chat-settings") && !event.target.closest("#chat-model-button")) setChatSettingsOpen(false);
    if (!chatHistory.hidden && !event.target.closest("#chat-history") && !event.target.closest("#chat-history-button")) setChatHistoryOpen(false);
  });
  function openChatFilePicker() {
    if (chatPickerRequested || chatFilePickerOpen || chatAttachButton.disabled) return;
    chatPickerRequested = true;
    renderChatFilePicker();
    chatPickerOpenTimeout = window.setTimeout(() => {
      chatPickerOpenTimeout = 0;
      if (!chatPickerRequested || chatFilePickerOpen) return;
      post("chatPickerCancel");
      chatPickerRequested = false;
      renderChatFilePicker();
      flashChatNotice("The file picker did not respond. Please try again.");
    }, 10000);
    post("chatPickFiles");
  }

  chatAttachButton.addEventListener("click", () => openChatFilePicker());
  chatFilePickerBack.addEventListener("click", () => {
    if (chatPickerLoading || !chatPickerListing?.can_go_up) return;
    chatPickerSelectedIds.clear();
    chatPickerErrorMessage = "";
    chatPickerLoading = true;
    chatPickerFocusAfterListing = true;
    armChatPickerOperationTimeout();
    renderChatFilePicker();
    chatFilePickerClose.focus();
    post("chatPickerUp");
  });
  chatFilePickerClose.addEventListener("click", () => closeChatFilePicker());
  chatFilePickerCancel.addEventListener("click", () => closeChatFilePicker());
  chatFilePickerAdd.addEventListener("click", () => {
    if (chatPickerLoading || !chatPickerListing) return;
    const entries = Array.isArray(chatPickerListing.entries) ? chatPickerListing.entries : [];
    const selectedIds = entries
      .filter((entry) => entry && !entry.is_directory && chatPickerSelectedIds.has(entry.id))
      .map((entry) => entry.id);
    if (!selectedIds.length || selectedIds.length > CHAT_ATTACHMENT_MAX_FILES - chatSelectedFiles.length) return;
    chatPickerErrorMessage = "";
    chatPickerLoading = true;
    armChatPickerOperationTimeout();
    renderChatFilePicker();
    chatFilePickerClose.focus();
    post("chatPickerAdd", { entries: selectedIds });
  });
  chatSendButton.addEventListener("click", () => chatStreaming ? stopChatRequest() : sendChatMessage());
  // Passive: this only toggles the button's visibility, so it must never block
  // the scroll itself. A transcript that scrolls janky is worse than a button
  // that updates a frame late.
  chatScroll.addEventListener("scroll", syncChatJumpBottom, { passive: true });
  if (chatJumpBottom) {
    chatJumpBottom.addEventListener("click", (event) => {
      // The control sits over the transcript; without this the click also lands
      // on whatever is underneath it.
      event.preventDefault();
      jumpChatToBottom();
      chatInput.focus();
    });
  }
  // Model links open in the default browser (WebView2 blocks target=_blank).
  chatMessagesEl.addEventListener("click", (event) => {
    const link = event.target.closest ? event.target.closest("a[href]") : null;
    if (!link || !chatMessagesEl.contains(link)) return;
    event.preventDefault();
    post("openExternal", link.href);
  });
  $("chat-voice-button").addEventListener("click", startChatVoice);
  chatInput.addEventListener("input", () => { resizeChatInput(); updateChatStreamingState(); });
  chatInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) { event.preventDefault(); sendChatMessage(); }
  });
  for (const button of document.querySelectorAll("[data-chat-prompt]")) {
    button.addEventListener("click", () => { chatInput.value = button.dataset.chatPrompt; resizeChatInput(); sendChatMessage(); });
  }

  function applyChatUpdate(state) {
    const hasRequestId = Object.prototype.hasOwnProperty.call(state, "requestId");
    let requestMatches = matchesActiveChatRequest(state);
    if (state.chatPickerOpen === true) {
      window.clearTimeout(chatPickerOpenTimeout);
      chatPickerOpenTimeout = 0;
      const wasOpen = chatFilePickerOpen;
      chatPickerRequested = false;
      chatFilePickerOpen = true;
      if (!wasOpen) {
        closeChatModelOptions();
        closeChatProviderOptions();
        setChatSettingsOpen(false);
        setChatHistoryOpen(false);
        chatFilePickerClose.focus();
      }
    }
    if (typeof state.chatPickerLoading === "boolean") chatPickerLoading = state.chatPickerLoading;
    if (state.chatPickerOpen === true && chatPickerLoading) armChatPickerOperationTimeout();
    if (state.chatPickerLoading === false || state.chatPickerClosed === true) clearChatPickerOperationTimeout();
    // The chip's dropdown: rows for the folder it names, or why there are none.
    if (state.chatFolderListing || state.chatFolderError !== undefined) {
      window.clearTimeout(scopeMenuTimeout);
      scopeMenuTimeout = 0;
      scopeMenuLoading = false;
      if (state.chatFolderError !== undefined) {
        const error = state.chatFolderError;
        scopeMenuError = typeof error === "string" && error ? error : "Nex couldn't read this folder.";
        scopeMenuEntries = [];
      } else {
        const listing = state.chatFolderListing;
        const asked = typeof state.chatFolderPath === "string" ? state.chatFolderPath : "";
        // A late answer for a folder the menu has already left must not replace
        // what is on screen, so the echo has to match the open request.
        if (!scopeMenuOpen || (asked && scopeMenuPath && asked !== scopeMenuPath)) {
          return;
        }
        scopeMenuError = "";
        scopeMenuEntries = (Array.isArray(listing?.entries) ? listing.entries : [])
          .filter((entry) => entry && typeof entry.name === "string" && typeof entry.path === "string")
          // `is_directory` is the wire name: the listing comes straight from
          // Rust, and reading a camelCase field here silently made every row a
          // file, which is why folders and files had the same icon.
          .map((entry) => ({ name: entry.name, isDirectory: entry.is_directory === true, path: entry.path }));
      }
      renderScopeMenu();
    }
    if (Object.prototype.hasOwnProperty.call(state, "chatPickerListing")) {
      chatPickerListing = state.chatPickerListing && typeof state.chatPickerListing === "object" ? state.chatPickerListing : null;
      chatPickerSelectedIds.clear();
      if (chatPickerFocusAfterListing && chatFilePickerOpen && !chatPickerLoading) {
        chatPickerFocusAfterListing = false;
        chatFilePickerLocation.focus();
      }
    }
    if (Object.prototype.hasOwnProperty.call(state, "chatPickerError")) {
      chatPickerErrorMessage = typeof state.chatPickerError === "string" ? state.chatPickerError : "";
      if (chatPickerErrorMessage && !chatFilePickerOpen) {
        window.clearTimeout(chatPickerOpenTimeout);
        chatPickerOpenTimeout = 0;
        chatPickerRequested = false;
        chatPickerLoading = false;
        flashChatNotice(chatPickerErrorMessage);
      }
    }
    if (state.chatPickerClosed === true) {
      const pickerError = typeof state.chatPickerError === "string" ? state.chatPickerError : "";
      const hasSelectedFiles = Array.isArray(state.chatFilesSelected) && state.chatFilesSelected.length > 0;
      closeChatFilePicker(false, !hasSelectedFiles);
      if (pickerError && !hasSelectedFiles) flashChatNotice(pickerError);
    }
    renderChatFilePicker();
    if (Array.isArray(state.chatFilesSelected)) {
      const files = state.chatFilesSelected.map((file) => {
        if (!file || typeof file.name !== "string" || typeof file.content !== "string") return null;
        return { name: file.name, size: chatTextEncoder.encode(file.content).length, text: async () => file.content };
      }).filter(Boolean);
      if (files.length) {
        void readSelectedChatFiles(files).then(() => {
          if (chatOpen && !chatFilePickerOpen) chatInput.focus();
        });
      }
    }
    if (state.chatConfigureResult && chatSavePending) {
      window.clearTimeout(chatSaveTimer);
      chatSaveTimer = 0;
      const { clearApiKey } = chatSavePending;
      chatSavePending = null;
      chatSaveButton.disabled = chatRemoveKeyButton.disabled = false;
      chatApiKeyInput.disabled = false;
      if (state.chatConfigureResult.ok) {
        chatSettingsDirty = false;
        chatApiKeyInput.value = "";
        chatSaveStatus.textContent = clearApiKey
          ? "Saved key removed. Add a key before using the API provider."
          : "Provider settings saved securely.";
      } else {
        chatSaveStatus.textContent = state.chatConfigureResult.error || "Provider settings could not be saved.";
        setChatSettingsOpen(true);
      }
    }
    if (state.chatConfig) {
      const wasChatGPTConnected = chatConfig.provider === "codex" && chatConfig.accountConnected;
      // A background status refresh must not replace an open, unsaved form.
      const draft = chatSettingsDirty && !state.chatConfigureResult ? {
        provider: chatProviderInput.value, model: chatModelInput.value, baseUrl: chatBaseUrlInput.value,
      } : null;
      chatConfig = { ...chatConfig, ...state.chatConfig };
      if (draft) {
        chatConfig.provider = draft.provider;
        chatConfig.model = draft.model;
        chatConfig.baseUrl = draft.baseUrl;
      }
      syncChatConfig();
      if (chatConnectionCheckPending) {
        window.clearTimeout(chatConnectionTimer);
        chatConnectionCheckPending = false;
        chatCheckButton.disabled = false;
        chatCheckButton.textContent = chatConfig.accountConnected ? "Refresh status" : "Check connection";
        if (chatConfig.accountConnected) flashChatNotice("ChatGPT account connected to Nex.");
        else { chatNotice.textContent = "ChatGPT is not connected to Nex. Choose Connect account to sign in."; chatNotice.classList.add("error"); }
      }
      if (!wasChatGPTConnected && chatConfig.provider === "codex" && chatConfig.accountConnected && !chatSettings.hidden) fetchChatModels(false);
      if (chatConfig.provider === "openai-compatible" && chatConfig.configured && chatModelsProvider !== "openai-compatible" && !chatModelsLoading) fetchChatModels(false);
    }
    if (typeof state.chatConnecting === "boolean") {
      window.clearTimeout(chatConnectTimer);
      chatConnectTimer = 0;
      chatConnectButton.disabled = state.chatConnecting;
      chatConnectButton.textContent = state.chatConnecting ? "Waiting for sign-in…" : "Connect account";
      chatConnectButton.setAttribute("aria-busy", String(state.chatConnecting));
    }
    if (typeof state.chatDisconnecting === "boolean") {
      window.clearTimeout(chatDisconnectTimer);
      chatDisconnectTimer = 0;
      chatDisconnectButton.disabled = state.chatDisconnecting;
      chatDisconnectButton.textContent = state.chatDisconnecting ? "Logging out…" : "Log out";
      chatDisconnectButton.setAttribute("aria-busy", String(state.chatDisconnecting));
      if (!state.chatDisconnecting) {
        chatConnectButton.disabled = false;
        chatConnectButton.textContent = "Connect account";
        chatConnectButton.setAttribute("aria-busy", "false");
      }
    }
    if (state.chatModels) {
      setChatModelsLoading(false);
      chatModelsAttempts = 0;
      if (state.chatModels.provider === chatProviderInput.value) {
        chatModels = Array.isArray(state.chatModels.models) ? state.chatModels.models : [];
        chatModelsProvider = state.chatModels.provider;
        if (chatProviderInput.value === "codex" && chatModels.length && !chatModels.some((model) => model.id === chatModelInput.value)) {
          const recommended = chatModels.find((model) => model.default || model.featured) || chatModels[0];
          chatModelInput.value = recommended.id;
          chatConfig.model = recommended.id;
          post("chatConfigure", { provider: "codex", baseUrl: chatBaseUrlInput.value, model: recommended.id, apiKey: "" });
        } else if (!chatModelInput.value && chatModels.length) {
          chatModelInput.value = chatModels[0].id;
          chatConfig.model = chatModelInput.value;
        }
        syncChatModelChoice();
        renderChatModelOptions();
        flashChatNotice(chatModels.length ? `${chatModels.length} models loaded.` : "No models were returned by this provider.");
      }
    }
    if (state.chatLimitReached && (!hasRequestId || requestMatches)) {
      chatLimitReached = { ...state.chatLimitReached };
      renderChatLimitReached();
    }
    if (state.chatActionPending && (!hasRequestId || requestMatches)) {
      // The model proposed an action. Nothing runs until the user clicks.
      chatPendingAction = { ...state.chatActionPending, requestId: state.requestId || chatActiveRequest?.requestId || null };
      // Streaming is over for now; the wait is on the user, not the provider.
      updateChatStreamingState(false);
      renderChatPendingAction();
    }
    if (state.chatNotice) flashChatNotice(state.chatNotice);
    if (state.chatError && (!hasRequestId || requestMatches)) {
      setChatModelsLoading(false);
      if (!chatModelOptions.hidden && !chatStreaming) renderChatModelOptions();
      window.clearTimeout(chatConnectTimer);
      chatConnectTimer = 0;
      chatConnectButton.disabled = false;
      chatConnectButton.textContent = "Connect account";
      chatConnectButton.setAttribute("aria-busy", "false");
      // The failure goes where the answer stopped: on that message, as its own
      // block. Writing it to the composer as well showed the same sentence
      // twice, and the footer copy never clears on its own. Errors that belong
      // to no turn (a bad key, a config problem) still use the footer.
      const last = chatMessages[chatMessages.length - 1];
      const inTranscript = requestMatches && last && last.role === "assistant";
      if (inTranscript) {
        last.errorText = state.chatError;
        // The turn is over. Without this the errored answer shows the waiting
        // dots again as soon as the next request sets chatActiveRequest.
        delete last.incomplete;
        chatNotice.textContent = "";
        chatNotice.classList.remove("error");
      } else {
        chatNotice.textContent = state.chatError;
        chatNotice.classList.add("error");
      }
      if (requestMatches) {
        chatActiveRequest = null;
        requestMatches = false;
        clearChatRunningAction();
        chatLiveStatus.textContent = "";
        updateChatStreamingState(false);
        renderChatMessages();
        persistChat();
      }
    }
    if (state.chatAction && requestMatches) {
      // The outcome replaces the running row; the cost moves onto the card.
      clearChatRunningAction();
      const last = chatMessages[chatMessages.length - 1];
      if (last && last.role === "assistant") {
        const action = state.chatAction;
        if (!Array.isArray(last.actions)) last.actions = [];
        last.actions.push({
          tool: typeof action.tool === "string" ? action.tool : "action",
          target: typeof action.target === "string" ? action.target : "",
          ok: action.ok !== false,
          summary: typeof action.summary === "string" ? action.summary : "",
          preview: typeof action.preview === "string" ? action.preview : "",
          duration_ms: typeof action.duration_ms === "number" ? action.duration_ms : null,
        });
        // The agent set a working folder and the user approved the card. It
        // belongs to this conversation, so it is stored here and survives a
        // reload with it, but a new conversation starts without one.
        if (typeof action.scope === "string" && action.scope) setChatScope(action.scope);
        renderChatMessages();
      }
      persistChat();
    }
    if (state.chatDelta && requestMatches) {
      const last = chatMessages[chatMessages.length - 1];
      if (last && last.role === "assistant") {
        if (state.chatDelta.text) last.content += state.chatDelta.text;
        if (state.chatDelta.status !== undefined) setChatLiveStatus(state.chatDelta.status || "");
        if (state.chatDelta.text && !chatRenderFrame) {
          const request = chatActiveRequest;
          chatRenderFrame = requestAnimationFrame(() => {
            chatRenderFrame = 0;
            if (request === chatActiveRequest) renderChatMessages(true);
          });
        }
      }
      persistChat();
    }
    if (state.chatDone && requestMatches) {
      // No run can still be in flight once the turn is over.
      clearChatRunningAction();
      const last = chatMessages[chatMessages.length - 1];
      if (last && last.role === "assistant") delete last.incomplete;
      chatActiveRequest = null;
      requestMatches = false;
      chatLiveStatus.textContent = "";
      updateChatStreamingState(false);
      renderChatMessages();
      persistChat();
    }
    // A dialog that expired is no longer answerable. Leaving it on screen meant
    // the user could still click Allow after the wait was over, and nothing
    // would happen - the turn had already ended.
    if (state.chatDone && chatPendingAction) {
      chatPendingAction = null;
      const stale = $("chat-pending-action");
      if (stale) stale.remove();
    }
    // The limit card survives chatDone on purpose: the turn has ended and the
    // Continue button is the only way forward, so clearing it would remove the
    // control exactly when it becomes useful.
    if (state.chatCancelled && requestMatches) {
      chatActiveRequest = null;
      chatLiveStatus.textContent = "Response stopped";
      markChatStopped();
      // A stopped command is not still running: the loop stopped reading, and
      // the card that would have replaced this row will not arrive.
      clearChatRunningAction();
      updateChatStreamingState(false);
      renderChatMessages();
      persistChat();
    }
  }

  // ── Rust → JS bridge ─────────────────────────────────────
  // ── dock: the launcher window at rest ─────────────────────
  //
  // The same window and the same glass; only the view and the geometry change.
  // Its width is the icons' width, so the page measures itself and asks the
  // host for exactly that - the launcher stays 760 wide.
  const dock = $("dock");
  const dockItems = $("dock-items");
  const dockWindows = $("dock-windows");
  const dockRestore = $("dock-restore");
  const dockAllApps = $("dock-all-apps");
  // Keep the end of a crowded strip reachable with a vertical mouse wheel.
  // The fixed All apps and recovery buttons and the chooser never scroll with it.
  dockItems?.addEventListener("wheel", e => {
    if (dockItems.scrollWidth <= dockItems.clientWidth || e.ctrlKey
        || Math.abs(e.deltaX) >= Math.abs(e.deltaY)) return;
    const unit = e.deltaMode === 1 ? 43 : e.deltaMode === 2 ? dockItems.clientWidth : 1;
    dockItems.scrollLeft += e.deltaY * unit;
    e.preventDefault();
  }, { passive: false });

  let dockEpoch = 0;
  let dockSizeRaf = 0;
  let dockRecoveryPaintEpoch = 0;
  let dockKey = "";

  function applyDockMode(state) {
    const { dockMode: on, dockGlass: glass, dockEpoch: epoch, dockMeasureNow: measureNow,
      dockRecovery: recovery, dockMaxWidth, dockMaxPopup } = state;
    if (!dock) return;
    const next = on && Number.isSafeInteger(epoch) && epoch > 0 ? epoch : 0;
    if (dockEpoch !== next) {
      if (dockSizeRaf) cancelAnimationFrame(dockSizeRaf);
      dockSizeRaf = 0;
      dockEpoch = next;
      dockRecoveryPaintEpoch = 0;
      // The group chooser belongs to the old presentation, even if the same
      // apps are running when the launcher gives the screen back to the dock.
      if (dockWindows) {
        dockWindows.hidden = true;
        dockWindows.replaceChildren();
      }
    }
    if (dockRestore) dockRestore.hidden = !dockEpoch || !recovery;
    dock.hidden = !dockEpoch;
    dock.dataset.glass = glass === true ? "true" : "false";
    const panel = $("panel");
    if (panel) panel.hidden = !!dockEpoch;
    if (!dockEpoch) return;
    // Apply both limits before even the synchronous, cloaked first frame.
    // A monitor change within this epoch must preserve the open chooser.
    dock.style.setProperty("--dock-max-width", Number.isFinite(dockMaxWidth) ? dockMaxWidth + "px" : "");
    dock.style.setProperty("--dock-max-popup", Number.isFinite(dockMaxPopup) ? dockMaxPopup + "px" : "");
    if (measureNow) reportDockFrame(dockEpoch);
    else sizeDock();
  }

  function reportDockFrame(epoch) {
    if (!epoch || epoch !== dockEpoch || dock.hidden) return;
    const rect = dock.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const list = dockWindows && !dockWindows.hidden ? dockWindows.getBoundingClientRect() : null;
    // One acknowledgement carries both the measured geometry and the turn
    // which produced it. Neither can ever be applied to a later presentation.
    post("dockFrame", { epoch, w: Math.ceil(rect.width), h: Math.ceil(rect.height + (list?.height || 0)) });
    // A fallback synchronous measurement can size an initially cloaked window.
    // It cannot prove recovery exists on screen. Wait out an actual paint.
    if (dockRestore && !dockRestore.hidden && dockRecoveryPaintEpoch !== epoch)
      requestAnimationFrame(() => requestAnimationFrame(() => {
        if (epoch !== dockEpoch) return;
        dockRecoveryPaintEpoch = epoch;
        reportDockRecovery(epoch);
      }));
  }

  function sizeDock() {
    if (!dockEpoch || dock.hidden || dockSizeRaf) return;
    const epoch = dockEpoch;
    dockSizeRaf = requestAnimationFrame(() => {
      if (epoch !== dockEpoch) return;
      dockSizeRaf = 0;
      reportDockFrame(epoch);
    });
  }

  // Only a painted, current, unobscured recovery control can lease Explorer.
  function reportDockRecovery(epoch) {
    if (!epoch || epoch !== dockEpoch || epoch !== dockRecoveryPaintEpoch || !dockRestore || dockRestore.hidden || dock.hidden) return;
    const box = dockRestore.getBoundingClientRect();
    if (box.width < 24 || box.height < 24) return;
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    if (hit && dockRestore.contains(hit)) post("dockRecoveryAlive", epoch);
  }

  if (dockRestore) {
    let pressEpoch = 0;
    dockRestore.onpointerdown = e => { pressEpoch = e.button === 0 ? dockEpoch : 0; };
    dockRestore.onpointercancel = () => { pressEpoch = 0; };
    dockRestore.onclick = e => {
      if (!dockRestore.hidden && dockEpoch && (e.detail === 0 || pressEpoch === dockEpoch)) {
        post("dockRestoreTaskbar", dockEpoch);
      }
      pressEpoch = 0;
    };
  }

  function hideDockWindows() {
    if (!dockWindows || dockWindows.hidden) return;
    dockWindows.hidden = true;
    dockWindows.replaceChildren();
    sizeDock();
  }

  function bindDockLibrary(button) {
    let pressed = 0;
    button.onpointerdown = e => { pressed = e.button === 0 ? dockEpoch : 0; };
    button.onpointercancel = () => { pressed = 0; };
    button.onclick = e => {
      if (!dock.hidden && dockEpoch && (e.detail === 0 || pressed === dockEpoch)) {
        hideDockWindows();
        post("dockAllApps", dockEpoch);
      }
      pressed = 0;
    };
  }
  bindDockLibrary(dockAllApps);

  /**
   * The windows behind one dock icon, above the dock.
   *
   * The window grows to hold this list - the dock stays at the bottom and the
   * glass covers the whole surface - so a group of five windows is one click
   * away instead of cycling.
   */
  function showDockWindows(group) {
    if (!dockWindows || !dockEpoch) return;
    const epoch = dockEpoch;
    dockWindows.replaceChildren();
    const title = document.createElement("div");
    title.className = "dock-window-app";
    title.textContent = group.app || "";
    dockWindows.appendChild(title);
    for (const win of group.windows || []) {
      const row = document.createElement("div");
      row.className = "dock-window-row";
      const open = document.createElement("button");
      open.type = "button";
      open.className = "dock-window";
      open.dataset.active = win.active ? "true" : "false";
      open.title = win.title;
      open.textContent = win.title;
      open.addEventListener("click", () => {
        if (epoch !== dockEpoch) return;
        post("dockActivate", { epoch, target: win.target });
        hideDockWindows();
      });
      const close = document.createElement("button");
      close.type = "button";
      close.className = "dock-window-close";
      close.title = "Close";
      close.setAttribute("aria-label", `Close ${win.title}`);
      close.textContent = "\u00d7";
      close.addEventListener("click", () => {
        if (epoch !== dockEpoch) return;
        row.remove();
        post("dockClose", { epoch, target: win.target });
        if (!dockWindows.querySelector(".dock-window-row")) hideDockWindows();
        else sizeDock();
      });
      row.append(open, close);
      dockWindows.appendChild(row);
    }
    dockWindows.hidden = false;
    sizeDock();
  }

  if (dock) dock.addEventListener("mouseleave", hideDockWindows);

  // One button per executable, kept across renders: adding or removing one app
  // must not blink every other icon in the row.
  const dockNodes = new Map();

  // A reused app button may acquire a different MRU window between press
  // and release. Keep the press bound to the window that was actually seen.
  function bindDockItemActions(node) {
    let press = null;
    const button = node.button;
    button.onpointerdown = (e) => {
      press = (e.button === 0 || e.button === 1) ? { button: e.button, epoch: dockEpoch, target: node.target } : null;
    };
    button.onpointercancel = () => { press = null; };
    function takeTarget(e) {
      const target = e.detail > 0
        ? (press?.button === e.button && press.epoch === dockEpoch ? press.target : null)
        : node.target;
      press = null;
      return target;
    }
    button.onclick = (e) => {
      const target = takeTarget(e);
      if (!dockEpoch || !target) return;
      for (const other of dockItems.children) other.dataset.active = "false";
      button.dataset.active = "true";
      post("dockActivate", { epoch: dockEpoch, target });
    };
    button.onauxclick = (e) => {
      if (e.button !== 1) return;
      e.preventDefault();
      const target = takeTarget(e);
      if (dockEpoch && target) post("dockMinimize", { epoch: dockEpoch, target });
    };
  }

  function renderDockGroups(groups) {
    if (!dockItems) return;
    const list = Array.isArray(groups) ? groups : [];
    // Identical content stops here: the host repeats the groups when the page
    // was not ready, and that repeat must not re-measure or re-resize.
    const key = JSON.stringify(list);
    if (key === dockKey) return;
    dockKey = key;
    // The list belonged to the old icons; a rebuild closes it.
    if (dockWindows) {
      dockWindows.hidden = true;
      dockWindows.replaceChildren();
    }

    const seen = new Set();
    // Walk the wanted order against the live children: an icon already in
    // place is left alone, a moved one is inserted, a new one is created.
    let anchor = dockItems.firstChild;
    for (const group of list) {
      const windows = Array.isArray(group.windows) ? group.windows : [];
      if (!windows.length) continue;
      seen.add(group.path);

      let node = dockNodes.get(group.path);
      if (!node) {
        node = { button: document.createElement("button"), img: null, letter: null };
        node.button.type = "button";
        node.button.className = "dock-item";
        bindDockItemActions(node);
        dockNodes.set(group.path, node);
      }
      const button = node.button;

      if (group.icon) {
        if (node.letter) {
          node.letter.remove();
          node.letter = null;
        }
        if (!node.img) {
          node.img = document.createElement("img");
          node.img.alt = "";
          node.img.draggable = false;
          button.appendChild(node.img);
        }
        if (node.img.getAttribute("src") !== group.icon) node.img.src = group.icon;
      } else {
        if (node.img) {
          node.img.remove();
          node.img = null;
        }
        if (!node.letter) {
          node.letter = document.createElement("span");
          node.letter.className = "dock-letter";
          button.appendChild(node.letter);
        }
        node.letter.textContent = (group.app || "?").slice(0, 1).toUpperCase();
      }

      const active = windows.some((w) => w.active);
      button.dataset.active = active ? "true" : "false";
      if (windows.length > 1) button.dataset.count = String(windows.length);
      else delete button.dataset.count;
      // The window the user last used is the one they mean when they click.
      const target = windows.find((w) => w.active) || windows[0];
      button.title =
        windows.length === 1 ? windows[0].title : `${group.app} (${windows.length} windows)`;

      node.target = target.target;
      // Hover for a group that has something to choose; right-click for any
      // group, because close should not need a second window to exist.
      button.onmouseenter =
        windows.length > 1 ? () => showDockWindows(group) : null;
      button.oncontextmenu = (event) => {
        event.preventDefault();
        showDockWindows(group);
      };

      if (button === anchor) {
        anchor = anchor.nextSibling;
      } else {
        dockItems.insertBefore(button, anchor);
      }
    }

    for (const [path, node] of dockNodes) {
      if (seen.has(path)) continue;
      node.button.remove();
      dockNodes.delete(path);
    }
    sizeDock();
  }

  window.nex = {
    apply(state) {
      if (typeof state.dockMode === "boolean") {
        applyDockMode(state);
        return;
      }
      if (Array.isArray(state.dockGroups)) {
        renderDockGroups(state.dockGroups);
        return;
      }
      if (!Array.isArray(state.rows) && (state.chatConfig || state.chatConfigureResult || state.chatModels || state.chatDelta || state.chatAction || state.chatDone || state.chatActionPending || state.chatLimitReached || state.chatError || state.chatNotice || state.chatPickerError !== undefined || state.chatPickerLoading !== undefined || state.chatPickerOpen !== undefined || state.chatPickerClosed !== undefined || state.chatPickerListing !== undefined || state.chatFolderListing !== undefined || state.chatFolderError !== undefined || state.chatCancelled || state.chatFilesSelected || typeof state.chatConnecting === "boolean" || typeof state.chatDisconnecting === "boolean")) {
        applyChatUpdate(state);
        return;
      }
      // Media state message: {"media": {...}} — no rows, no re-render.
      if (state.media && typeof state.media === "object" && !Array.isArray(state.rows)) {
        mediaState = state.media;
        renderMedia();
        return;
      }

      // What's New content: {"whatsNew": {"version","markdown"}} — renders
      // into the open view without touching search state.
      if (state.whatsNew && typeof state.whatsNew === "object" && !Array.isArray(state.rows)) {
        // Stored even while closed: a close-then-reopen during the fetch
        // must still render the late arrival instead of refetching.
        whatsNewContent = state.whatsNew;
        if (whatsNewOpen) renderWhatsNew();
        return;
      }

      // Catalogues can finish while this list is open. Patch only metadata;
      // never rearrange an already-open menu beneath the pointer.
      if (Array.isArray(state.contextCapabilities)) {
        applyContextCapabilities(state.contextCapabilities, state.rowsRevision, paintedRowsRevision, currentRows);
        return;
      }

      // Icon data message: {"icons": {"path": "data:...", ...}}
      // Sent as a separate PostWebMessageAsJson after the state message.
      // Early return before closing footer menu — icons-only pushes must not
      // interfere with the power dropup the user may be interacting with.
      if (state.icons && typeof state.icons === "object" && !state.rows) {
        for (const [path, dataUri] of Object.entries(state.icons)) {
          iconCache.set(path, dataUri);
        }
        patchIcons();
        return;
      }

      // Adaptive-ink-only update: the worker sends these while the
      // backdrop moves. Apply before the menu-closing below so a moving
      // backdrop cannot dismiss an open power/context menu.
      if (!Array.isArray(state.rows) && typeof state.glassInk === "number") {
        document.documentElement.style.setProperty("--glass-ink", state.glassInk + "%");
        return;
      }

      const wasGlassWaiting = glassWaitingForShow;
      const wasGlassNative = document.documentElement.classList.contains("glass-native");
      if (Number.isSafeInteger(state.showId) && state.showId >= 0 && state.showId !== activeShowId) {
        activeShowId = state.showId;
        showContentPainted = false;
        // CIQ-236: the host needs to know whether a slow first paint was the
        // page waking up or the compositor arriving late.
        showRecvAt = performance.now();
        paintedRafAt = 0;
      }

      // Close the power panel / confirm whenever Rust pushes a fresh state
      // (show, hide, query change, etc.)
      topPower.closeMenu();
      topPower.closeConfirm();
      if (state.showPending || state.bentoView || (Array.isArray(state.rows) &&
          (state.rowsRevision !== paintedRowsRevision || state.query !== paintedQuery))) {
        hideContextMenu();
      }

      // Lightweight selection-only update (no rows = incremental).
      if (!Array.isArray(state.rows) && typeof state.selected === "number") {
        setSelected(state.selected, true);
        return;
      }

      // Lightweight status-only update — apply without re-rendering rows.
      if (!Array.isArray(state.rows) && typeof state.status === "string") {
        statusEl.dataset.text = state.status || "";
        if (state.status.startsWith("Updated")) {
          updateAvailable = false;
          updateBtn.disabled = true;
          updateBtnLabel.textContent = "Updated";
          updateBtn.hidden = true;
          syncUpdateNotice();
        } else if (state.status.startsWith("Up to date")) {
          // Silent when current: no pill, no confirmation. The status
          // line still carries the version for anyone looking.
          updateAvailable = false;
          window.clearTimeout(updateConfirmTimer);
          syncUpdateNotice();
        } else if (state.status.startsWith("Update failed") || state.status.startsWith("Could not")) {
          updateBtn.disabled = false;
          updateBtnLabel.textContent = "Retry";
        }
        // Don't rebuild the result nodes for a message-only push. New or
        // cleared status text can still change the bare/expanded geometry.
        const previousText = statusEl.textContent;
        launcherStatus(rows.filter(row => isResultRow(row) && tabMatches(row)).length);
        if (pendingShow && state.status.trim()) fireShowReveal();
        else if (previousText !== statusEl.textContent) measure();
        return;
      }

      if (state.theme) document.documentElement.dataset.theme = state.theme;

      // Panel background: opaque black/white paint solid and force the
      // matching palette (light text can't survive a white panel);
      // glass and acrylic follow the system theme untouched. Acrylic is not
      // opaque and not glass: it takes the flat 1 px outline instead of the
      // glass rim, which is lit from one corner and reads as a broken border.
      if (typeof state.panelBackground === "string") {
        const root = document.documentElement;
        root.classList.toggle("bg-black", state.panelBackground === "black");
        root.classList.toggle("bg-white", state.panelBackground === "white");
        root.classList.toggle("bg-acrylic", state.panelBackground === "acrylic");
        if (state.panelBackground === "white") root.dataset.theme = "light";
        else if (state.panelBackground === "black") root.dataset.theme = "dark";
      }
      if (typeof state.opaqueDwmFrame === "boolean") {
        document.documentElement.classList.toggle("opaque-dwm-frame", state.opaqueDwmFrame);
      }

      // The Windows accent (state.accent) is not applied: the palette is
      // monochrome and --accent is its strongest neutral, paired with
      // --accent-fg. A saturated system colour would break that pairing.

      // Toggle grid/list layout based on Rust config
      syncAppLibrary(state);
      if (typeof state.gridView === "boolean") {
        list.classList.toggle("grid-view", state.gridView);
      }

      // Toggle bento view for clipboard history
      if (typeof state.bentoView === "boolean") {
        list.classList.toggle("bento-view", state.bentoView);
      }

      // Only overwrite the input if Rust changed it out from under us
      // (e.g. clear on hide, quick-shortcut expansion).
      if (typeof state.query === "string" && !searchComposing) {
        let display = state.query;
        let wasCmd = inCommandMode;
        if (!appLibrary && (display.startsWith("@") || display.startsWith(">"))) {
          inCommandMode = true;
          display = display.slice(1);
        } else {
          inCommandMode = false;
        }
        if (wasCmd !== inCommandMode) updateSearchIcon();
        if (display !== input.value) {
          queryEcho = display;
          input.value = display;
        }
      }

      // Use the title from this query snapshot, never as a prefix cache
      // for subsequent edits. WebView displays either command marker as @.
      completion = !searchComposing && typeof state.completion === "string"
        ? state.completion : "";
      completionQuery = completion && typeof state.query === "string"
        ? state.query.replace(/^>/, "@") : "";

      // Update availability: show/hide update notice. Update and
      // What's New are independent pills now (see syncUpdateNotice).
      if (typeof state.updateAvailable === "boolean" || typeof state.whatsNewPending !== "undefined") {
        if (typeof state.updateAvailable === "boolean") {
          updateAvailable = state.updateAvailable;
        }
        if (typeof state.whatsNewPending !== "undefined") {
          whatsNewPending = typeof state.whatsNewPending === "string" ? state.whatsNewPending : null;
        }
        syncUpdateNotice();
      }

      // A hide push means a fresh show comes next: never resume into
      // the What's New view, always back to search.
      if (state.overlayVisible === false) {
        if (whatsNewOpen) closeWhatsNew();
        pendingShow = false;
        window.clearTimeout(showRevealTimer);
        showRevealTimer = 0;
      }

      // The show push arrives before the panel is revealed: the palette
      // it carries is the first frame painted, so it must not ease.
      const showPush = state.overlayVisible === true && !overlayVisible;
      if (typeof state.overlayVisible === "boolean") {
        overlayVisible = state.overlayVisible;
      }
      if (showPush) {
        // WebView stays warm across hides, so reset stale pin scroll on show.
        quickLaunchPins.scrollLeft = 0;
        requestAnimationFrame(() => { sizePinViewport(); updatePinNav(); });
      }
      if (typeof state.compactView === "boolean") {
        // The compact flag rides on every state push; reset pin scroll only
        // on an actual view switch, not per keystroke (state pushes while
        // typing carry the same true value).
        const switched = compactView !== state.compactView;
        compactView = state.compactView;
        document.documentElement.classList.toggle("compact-view", state.compactView);
        if (state.compactView) {
          topPower.closeMenu();
          topPower.closeConfirm();
          // A tip shown a moment before the switch would hang over the new bar.
          hideTip();
        }
        if (switched) {
          // Re-measure after the view switch re-flows the bar; scrolling in
          // expanded view clamps/reset scrollLeft, so also clear stale scroll.
          quickLaunchPins.scrollLeft = 0;
          requestAnimationFrame(() => { sizePinViewport(); updatePinNav(); });
        }
      }
      // Every show starts on All: the tab is a within-session filter, not
      // a remembered preference.
      if (showPush && activeTab !== "all") {
        activeTab = "all";
        syncTabButtons();
      }
      // The remembered pointer position only describes the pointer while
      // it is over the panel. If the show finds it elsewhere, drop it:
      // row hover fires on mousemove alone, and recalling a position from
      // the last session would select a row nobody is pointing at.
      if (showPush && state.pointerOverPanel === false) {
        lastMouseX = -1;
        lastMouseY = -1;
      }

      // Native glass below the page: drop painted backgrounds so the
      // refracted layer shows through instead of acrylic.
      if (typeof state.glassNative === "boolean") {
        document.documentElement.classList.toggle("glass-native", state.glassNative);
      }
      if (typeof state.glassWaiting === "boolean") {
        glassWaitingForShow = state.glassWaiting;
      }
      if (typeof state.glassClip === "string") {
        document.documentElement.style.setProperty("--glass-clip", state.glassClip);
        // One radius for the whole shell: the clip polygon above is generated
        // from this same number, so a change to it can never leave the page
        // clipping on the old curve while everything else uses the new one.
        if (state.glassRadius !== undefined) {
          document.documentElement.style.setProperty("--radius", state.glassRadius + "px");
        }
      }

      // Vibrancy: the material picks the palette, not the system theme,
      // so text stays dark on a light surface and light on a dark one.
      if (typeof state.glassLight === "boolean") {
        const root = document.documentElement;
        const isLight = state.glassLight;
        // Material flips are a step change; ramp the palette so the
        // panel eases between surfaces instead of flashing. The class
        // only arms transitions for the length of the swap.
        //
        // Except on the push that opens the panel: it is painted before
        // the window is revealed, so easing there would paint the last
        // session's palette first and fade out of it. Snap that one.
        if (root.classList.contains("glass-light") !== isLight && !showPush) {
          root.classList.add("glass-fading");
          clearTimeout(glassFadeTimer);
          glassFadeTimer = setTimeout(() => root.classList.remove("glass-fading"), 300);
        }
        root.classList.toggle("glass-light", isLight);
        root.classList.toggle("glass-dark", !isLight);
      }
      // Adaptive ink: how far the text tokens move toward pure white/black
      // on the current glass surface. Quantized upstream; no easing here
      // (steps are sub-perceptual, and a flip still uses glass-fading).
      if (typeof state.glassInk === "number") {
        document.documentElement.style.setProperty("--glass-ink", state.glassInk + "%");
      }

      // Track QL presence before overwriting rows — used to detect
      // quick-launch → results transition for immediate resize.
      const prevHadQuickLaunch = rows.some(r => r.role === "quick_launch");
      const prevHadAction = rows.some(r => r.kind === "action");
      const wasIdle = bodyEl.classList.contains("idle");
      const prevRowCount = rows.length;
      const prevHadInline = rows.some(r => r.kind === "file" || r.kind === "folder");
      const prevHadApp = rows.some(r => r.kind === "app");

      paintedRowsRevision = state.rowsRevision;
      paintedQuery = state.query;
      rows = Array.isArray(state.rows) ? state.rows : [];
      selected = typeof state.selected === "number" ? state.selected : 0;

      // Store Quick Launch items if provided
      if (Array.isArray(state.quickLaunch)) {
        quickLaunchItems = state.quickLaunch;
        renderQuickLaunchPins();
      }

      // Placeholder is applied by renderCompletion() (single source of
      // truth, mode-aware) — here we only remember what Rust pushed.
      pushedPlaceholder = typeof state.placeholder === "string" ? state.placeholder : "";

      statusEl.dataset.text = state.status || "";

      // Signal that the next render should fire post("painted")
      // so the Rust side can show + focus the window. Only set on
      // show (when Rust sends showPending=true in the state JSON).
      // Also reset scroll position — otherwise scrollTop survives
      // across hide/show and new queries start at old scroll depth.
      const isShow = state.showPending;
      if (isShow) {
        pendingShow = true;
        lastH = 0; // fresh show cycle: trigger resize on first content paint
        // Take focus before the reveal. Rust focuses again after the first
        // paint, but a key typed in that gap used to land on <body> and be
        // dropped — that is the "first keystroke does nothing" compact-view
        // bug.
        input.focus({ preventScroll: true });
        scrollToInstant(0);
        // Reveal waits for content (or the cap below) - never the idle
        // mid-state. needsPainted is consumed by measure's paint path.
        needsPainted = false;
        window.clearTimeout(showRevealTimer);
        // Ready content or settled idle can reveal on the next paint.
        // Deferred Quick Launch keeps the cap until its feed settles.
        if (showContentReady(state)) {
          pendingShow = false;
          needsPainted = true;
          showRevealTimer = 0;
        } else {
          showRevealTimer = window.setTimeout(fireShowReveal, 500);
        }
        // Transient model-settings state must not survive hide/show.
        setChatSettingsOpen(false);
        // Suppress hover tooltips during the reveal so a stale or
        // spurious "Settings" popup can't flash over the panel.
        hideTip();
        tipsArmed = false;
        window.clearTimeout(tipsArmTimer);
        tipsArmTimer = window.setTimeout(() => { tipsArmed = true; }, 600);
      }
      render();

      // Structural transitions → post immediate resize so the window
      // follows right away instead of waiting for the debounced growth
      // path (2x rAF in measure() + 100ms Rust debounce): QL → results,
      // idle/empty → content, >= 2-row jumps (row-count based so
      // mixed grid/row-list content triggers regardless of pixel delta),
      // first inline (file/folder) row appearing under an app grid, and
      // app-grid presence flipping on/off. The pixel-delta bigJump (70px)
      // misses single 46px row growth and equal-height layout flips,
      // which then pop after the 100ms debounce.
      const nowHasInline = rows.some(r => r.kind === "file" || r.kind === "folder");
      const nowHasApp = rows.some(r => r.kind === "app");
      if ((prevHadQuickLaunch
        || wasIdle
        || rows.length - prevRowCount >= 2
        || (!prevHadAction && rows.some(r => r.kind === "action"))
        || (!prevHadInline && nowHasInline)
        || (prevHadApp !== nowHasApp))
        && rows.length > 0) {
        const h = Math.ceil(panel.getBoundingClientRect().height);
        if (h > 0) {
          lastH = h;
          post("resize", { v: h, immediate: true, src: "measure-expand" });
        }
      }

      // Reveal on rows, a real notice, or a settled empty idle snapshot.
      // A deferred feed can finish with zero rows; don't wait out the
      // timeout when the host has already cleared contentPending.
      if (pendingShow && showContentReady(state)) {
        fireShowReveal();
      }

      renderCompletion();
      const glassNativeChanged = wasGlassNative
        !== document.documentElement.classList.contains("glass-native");
      if (state.overlayVisible !== false
        && showContentPainted
        && !glassWaitingForShow
        && ((wasGlassWaiting && !glassWaitingForShow) || glassNativeChanged)) {
        schedulePaintedAck();
      }
    },

    focus() {
      // Called by Rust via evaluate_script after every Show + painted.
      // Reset scroll here too — covers any case where the state-push
      // reset was dropped (race, coalesced render, etc).
      scrollToInstant(0);
      input.focus();
      input.select();
    },
  };

  // Tell Rust the page is ready to receive state.
  // Do NOT call measure() here — it posts "painted" which races with
  // the first push_state.  painted must only fire after nex.apply()
  // renders the pushed state, otherwise the window appears blank.
  post("ready");

  // ── footer actions ─────────────────────────────────────────
  const footerActions = $("footer-actions");
  const FOOTER_LINKS = {
    github: "https://github.com/haxllo/nex",
    website: "https://nexapp.live",
  };

  footerActions.addEventListener("click", (event) => {
    const button = event.target.closest("[data-footer-action]");
    if (!button) return;
    const action = button.dataset.footerAction;
    if (action === "settings") post("settings");
    else if (FOOTER_LINKS[action]) post("openExternal", FOOTER_LINKS[action]);
    input.focus();
  });

  // ── update button ───────────────────────────────────────────
  // Update and What's New are independent pills: a pending post-update
  // version no longer hijacks the Update entry point, so a newer
  // release stays reachable without viewing notes first.
  function syncUpdateNotice() {
    const show = updateAvailable || whatsNewPending !== null;
    const pillsChanged = show !== !updateNotice.classList.contains("hidden")
      || whatsNewBtn.hidden !== (whatsNewPending === null);
    updateNotice.classList.toggle("hidden", !show);
    whatsNewBtn.hidden = whatsNewPending === null;
    if (whatsNewPending !== null) {
      whatsNewBtn.setAttribute("aria-label", "See what's new in version " + whatsNewPending);
    }
    if (!updateBtn.disabled) {
      updateBtn.setAttribute("aria-label", "Update available");
      updateBtnLabel.textContent = updateAvailable ? "Update" : "";
    }
    updateBtn.hidden = !updateAvailable;
    // Pills appearing/disappearing reflow the row without a window resize,
    // so the pins viewport must re-measure (and re-anchor) explicitly.
    if (pillsChanged) requestAnimationFrame(() => { sizePinViewport(); updatePinNav(); });
  }

  updateBtn.addEventListener("click", () => {
    // No pill state change here: progress lives in the status line
    // ("Updating..."), and the pill hides itself on success. Only
    // failures resurface it as Retry. Prevents double-launch.
    if (updateBtn.disabled) return;
    updateBtn.disabled = true;
    post("checkUpdates");
  });

  whatsNewBtn.addEventListener("click", () => {
    openWhatsNew();
  });

  // ── what's new view ─────────────────────────────────────────
  // Static interaction tips: the hidden gestures users otherwise never
  // discover. Always shown under the version highlights.
  const WHATS_NEW_TIPS = [
    ["Tab", "opens the media view while music plays"],
    ["@", "enters command mode"],
    ["↑ ↓", "move through results"],
    ["Enter", "launches the selected item"],
    ["Esc", "closes the overlay"],
  ];

  function escapeHtml(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }

  // Small, safe markdown subset for release notes. Raw HTML never passes
  // through, and all user-facing paragraphs and list items remain visible.
  function renderInlineMd(s) {
    let out = escapeHtml(s);
    out = out.replace(/`([^`]+)`/g, "<code>$1</code>");
    out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    out = out.replace(/\[([^\]]+)\]\(([^)]+)\)/g, '<span class="wn-link">$1</span>');
    return out;
  }

  // Two levels, and they behave differently: the intro is always visible, and
  // each "###" is a drawer. A release this size is a wall as one block, and a
  // wall people scroll past is the same as no notes at all.
  function renderWhatsNewMarkdown(md, heroUri) {
    const intro = { paragraphs: [], items: [] };
    const sections = [];
    let target = intro;
    let paragraph = [];
    let title = "";

    const flushParagraph = () => {
      if (!paragraph.length) return;
      target.paragraphs.push(paragraph.join(" "));
      paragraph = [];
    };

    for (const raw of md.replace(/\r\n/g, "\n").split("\n")) {
      const line = raw.trimEnd();
      const text = line.trim();
      if (!text) {
        flushParagraph();
        continue;
      }

      const heading = text.match(/^(#{2,4})\s+(.+)$/);
      if (heading) {
        flushParagraph();
        const level = heading[1].length;
        const label = heading[2].trim();
        // The first "##" names the page. Every later one is a drawer, same as
        // "###": the header above already carries the version, so a second
        // title would just compete with it.
        if (level === 2 && !title && !sections.length) {
          title = label;
          continue;
        }
        if (level === 2 || level === 3) {
          const section = { title: label, paragraphs: [], items: [] };
          sections.push(section);
          target = section;
          continue;
        }
        target.paragraphs.push(`**${label}**`);
        continue;
      }

      const bullet = text.match(/^[-*]\s+(.+)$/);
      if (bullet) {
        flushParagraph();
        target.items.push(bullet[1]);
        continue;
      }

      // An indented line continues the bullet above it, so a long item can be
      // written across lines in the document without becoming a new one.
      if (target.items.length && /^\s{2,}\S/.test(line)) {
        target.items[target.items.length - 1] += ` ${text}`;
        continue;
      }

      flushParagraph();
      paragraph.push(text);
    }
    flushParagraph();

    const renderList = (items) => (items.length
      ? `<div class="whats-new-list">${items
        .map((item) => `<div class="whats-new-item"><span>${renderInlineMd(item)}</span></div>`)
        .join("")}</div>`
      : "");
    const renderParagraphs = (paragraphs) => paragraphs
      .map((entry) => `<p class="whats-new-copy">${renderInlineMd(entry)}</p>`)
      .join("");

    const titleHtml = title ? `<h2 class="wn-heading">${renderInlineMd(title)}</h2>` : "";
    const heroHtml = heroUri ? `<img class="wn-hero" alt="" src="${escapeHtml(heroUri)}">` : "";
    const introHtml = renderParagraphs(intro.paragraphs) + renderList(intro.items);
    const sectionsHtml = sections
      .map((section) => `<details class="wn-section"><summary>`
        + `<svg class="wn-chevron" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6l6 6-6 6"/></svg>`
        + `<span>${renderInlineMd(section.title)}</span></summary>`
        + `<div class="wn-section-body">${renderParagraphs(section.paragraphs) + renderList(section.items)}</div>`
        + `</details>`)
      .join("");

    return titleHtml + heroHtml + introHtml + sectionsHtml;
  }

  function postWhatsNewResize() {
    requestAnimationFrame(() => {
      const h = Math.ceil(panel.getBoundingClientRect().height);
      if (h > 0) {
        lastH = h;
        post("resize", { v: h, immediate: true, src: "whatsnew" });
      }
    });
  }

  // The version is metadata, so it sits on the heading's baseline at the far
  // end of the same row rather than on a line of its own above it. It is also
  // the way out of the page: clicking it opens the release it describes.
  function pairHeadingWithVersion(version) {
    const label = version ? "v" + version : "";
    if (!label) return;
    let row = whatsNewItems.querySelector(".wn-title-row");
    if (!row) {
      row = document.createElement("div");
      row.className = "wn-title-row";
      whatsNewItems.prepend(row);
    }
    const heading = row.querySelector(".wn-heading");
    if (!heading) {
      const existing = whatsNewItems.querySelector(".wn-heading");
      if (existing) row.prepend(existing);
    }
    const button = document.createElement("button");
    button.type = "button";
    button.className = "wn-version";
    button.textContent = label;
    button.title = "Open the release page";
    button.setAttribute("aria-label", "Open the release page for " + label);
    button.addEventListener("click", () => post("whatsNewRelease"));
    row.append(button);
  }

  function renderWhatsNew() {
    if (!whatsNewOpen) return;
    const version = whatsNewContent?.version || whatsNewPending || "";
    const md = whatsNewContent && typeof whatsNewContent.markdown === "string"
      ? whatsNewContent.markdown.trim()
      : "";
    const heroUri = whatsNewContent && typeof whatsNewContent.hero === "string"
      ? whatsNewContent.hero
      : "";
    whatsNewItems.innerHTML = md
      ? renderWhatsNewMarkdown(md, heroUri)
      : `<p class="whats-new-copy">This release brings fixes and polish. You're all set.</p>`;
    pairHeadingWithVersion(version);
    // Two things change this page's height after the first measurement: the
    // banner decodes, and a drawer opens. Without a re-measure the window keeps
    // whatever height the page had while it was still assembling - which is how
    // the release page opened as a short box with the copy cut off.
    for (const drawer of whatsNewItems.querySelectorAll("details.wn-section")) {
      drawer.addEventListener("toggle", postWhatsNewResize);
    }
    const hero = whatsNewItems.querySelector(".wn-hero");
    if (hero && !hero.complete) {
      hero.addEventListener("load", postWhatsNewResize, { once: true });
    }
    whatsNewTips.innerHTML =
      `<div class="tips-heading">Good to know</div>` +
      WHATS_NEW_TIPS.map(([k, v]) => `<div><kbd>${escapeHtml(k)}</kbd> ${escapeHtml(v)}</div>`).join("");
    postWhatsNewResize();
  }

  function openWhatsNew() {
    if (whatsNewOpen) return;
    if (chatOpen) closeChatView(false);
    if (mediaOpen) closeMediaView();
    topPower.closeMenu();
    topPower.closeConfirm();
    hideContextMenu();
    whatsNewOpen = true;
    panel.classList.add("whats-new-open");
    whatsNewScroll.scrollTop = 0;
    // Fetch only without cached notes: a close-then-reopen while the
    // first fetch is in flight must not spend a second fetch, and the
    // late arrival renders via nex.apply below.
    if (!whatsNewContent) post("whatsNew");
    renderWhatsNew();
    postWhatsNewResize();
    // The pill keeps saying what it said until this frame is on screen.
    whatsNewPainted = false;
    requestAnimationFrame(() => {
      if (whatsNewOpen && overlayVisible) whatsNewPainted = true;
    });
  }

  // Report what the user has actually been shown. Called on every close,
  // including the one a hide push causes: by then the page either painted
  // while visible or it did not, and only the first case is "seen".
  function reportWhatsNewSeen() {
    if (!whatsNewPainted || whatsNewSeenSent) return;
    whatsNewSeenSent = true;
    whatsNewPainted = false;
    whatsNewPending = null;
    syncUpdateNotice();
    post("whatsNewSeen");
  }

  function closeWhatsNew() {
    if (!whatsNewOpen) return;
    reportWhatsNewSeen();
    whatsNewOpen = false;
    // Cached notes stay: reopening renders instantly without refetching.
    panel.classList.remove("whats-new-open");
    postWhatsNewResize();
    input.focus();
  }

  document.getElementById("whats-new-dismiss").addEventListener("click", () => {
    closeWhatsNew();
  });

  // ── media view ──────────────────────────────────────────────
  function fmtTime(secs) {
    if (!isFinite(secs) || secs < 0) secs = 0;
    const m = Math.floor(secs / 60);
    const s = Math.floor(secs % 60);
    return m + ":" + String(s).padStart(2, "0");
  }

  function postMediaResize(settleFrames = 0) {
    // The panel height changed (search UI hidden/shown) — tell Rust to
    // hug the new content height immediately, like structural resizes.
    schedulePanelHeight(settleFrames);
  }

  // Calculated playback clock. Rust pushes jitter by fractions of a
  // second, so mid-track pushes are never adopted — adopting any of them
  // yanks the bar and timer back and forth. The anchor is set on genuine
  // events only (track change, seek, play/pause flip, user drag); frames
  // derive position from the monotonic wall clock, so the bar can never
  // move backward except on a real discontinuity.
  let mediaAnchor = { key: "", status: "", pos: 0, at: 0 };
  let mediaRaf = 0;
  let mediaLastPushAt = 0;
  let mediaLastPushPos = 0;

  function mediaTrackKey(m) {
    // Normalized + duration rounded: SMTC metadata can flicker cosmetically
    // (whitespace, float dust) without the track actually changing.
    const norm = (s) => (s || "").trim().replace(/\s+/g, " ");
    return [m.session_key || "", norm(m.title), norm(m.artist), norm(m.album), Math.round(Number(m.duration_secs) || 0)].join("");
  }

  function mediaShownPos() {
    return window.NexMediaClock.shownPosition(
      mediaAnchor,
      performance.now(),
      mediaLastPushAt,
      mediaLastPushPos,
      stallHold,
    );
  }

  // Awaiting-confirmation jump: a single far-off push may be a stale
  // SMTC read, so large jumps only apply after two consecutive pushes
  // agree. Genuine seeks/track changes confirm within ~1s.
  let pendingJump = null;
  // Seek round-trip: after a drag, pushes sampled before the seek
  // completes are stale — coast optimistically until this wall-clock
  // deadline passes. Set on every drag move so it covers the release.
  let settleUntil = 0;
  // Sample floor (Rust unix-millis): pushes sampled before the last
  // drag/switch are discarded in renderMedia — stale in-flight
  // snapshots must not move the bar backward.
  let anchorFloor = 0;
  // Stall tracking: a source frozen while claiming playing (buffering)
  // would otherwise arm the confirm path and yank the bar backward.
  // Frozen 3s+ → hold the displayed spot until the source moves again.
  let stallPos = null;
  let stallAt = 0;
  let stallHold = null;

  function syncMediaAnchor(m) {
    // Seek round-trip in flight: coast on the optimistic drag target.
    if (performance.now() < settleUntil) return;
    const key = mediaTrackKey(m);
    const pushed = Number(m.position_secs) || 0;
    const now = performance.now();
    const sourceWasStale = mediaLastPushAt > 0 && now - mediaLastPushAt > 4000;
    // Mid-drag: the user owns the bar — only adopt identity changes,
    // never yank the position back to a stale push.
    if (seeking && key === mediaAnchor.key) {
      mediaAnchor.status = m.status;
      return;
    }
    // New track, status flip, or first sighting. The bar is pure
    // calculation: only a new track adopts the pushed position. Status
    // flips keep the calculated spot — pushes jitter and any adoption
    // yanks the bar and timer.
    if (key !== mediaAnchor.key || m.status !== mediaAnchor.status) {
      // Displayed spot before clearing stall state — pausing mid-stall
      // must freeze where the bar visibly was, not the coasted anchor.
      const shownBefore = mediaShownPos();
      pendingJump = null;
      stallPos = null;
      stallHold = null;
      if (key !== mediaAnchor.key) {
        mediaAnchor = { key, status: m.status, pos: pushed, at: now };
      } else if (m.status === "playing") {
        // Resumed: continue from the frozen spot, fresh clock base.
        mediaAnchor = { key, status: m.status, pos: mediaAnchor.pos, at: now };
      } else {
        // Paused: freeze exactly where the bar was, not where the
        // stale push claims.
        mediaAnchor = { key, status: m.status, pos: Math.max(shownBefore, 0), at: now };
      }
      return;
    }
    if (m.status !== "playing") {
      // Paused: frozen. User drags already moved the anchor
      // optimistically; external seeks apply on resume.
      return;
    }
    if (sourceWasStale) {
      mediaAnchor = window.NexMediaClock.resumeFromHold(
        { ...mediaAnchor, key, status: m.status },
        mediaLastPushPos,
        pushed,
        now,
      );
      stallPos = pushed;
      stallAt = now;
      stallHold = null;
      pendingJump = null;
      return;
    }
    // Stall: source frozen while claiming playing (buffering, slow
    // network). Without this the frozen pair agrees, the confirm path
    // adopts it, and the bar yanks backward — then forward on recovery.
    // Instead hold the displayed spot until the source moves again.
    if (stallPos !== null && Math.abs(pushed - stallPos) < 0.5) {
      if (now - stallAt > 3000) {
        if (stallHold === null) stallHold = Math.max(mediaShownPos(), 0);
        pendingJump = null;
        return;
      }
    } else {
      const held = stallHold;
      stallPos = pushed;
      stallAt = now;
      stallHold = null;
      if (held !== null) {
        mediaAnchor = window.NexMediaClock.resumeFromHold(
          { ...mediaAnchor, key, status: m.status },
          held,
          pushed,
          now,
        );
      }
    }
    // Same track, still playing: a large jump is only trusted once a
    // second consecutive push confirms it (real seek or track restart).
    // A lone far-off push is treated as a stale SMTC read and ignored,
    // so one glitchy sample can never yank the bar back and forth.
    // Anything within 3s is ignored outright — the wall-clock calculation
    // coasts through push jitter instead of adopting it.
    if (Math.abs(pushed - mediaShownPos()) > 3) {
      if (pendingJump && Math.abs(pushed - pendingJump.pos) <= 1) {
        pendingJump.hits += 1;
        if (pendingJump.hits >= 2) {
          // Backward-adopt veto: agreeing yet mutually frozen pushes
          // while playing = a stalled source winning the race against
          // the stall block above — not a seek. Hold the displayed
          // spot instead of yanking back. Forward adopts always proceed
          // (recovery, restarts); genuine seek-backs advance ~1s per
          // push and never trip the frozen test.
          if (pushed < mediaShownPos() && Math.abs(pushed - pendingJump.pos) < 0.25) {
            if (stallHold === null) stallHold = Math.max(mediaShownPos(), 0);
            stallPos = pushed;
            stallAt = now;
            pendingJump = null;
            return;
          }
          mediaAnchor = { key, status: m.status, pos: pushed, at: now };
          // Fresh anchor = fresh stall tracking; stale baselines here
          // caused instant false stalls after every adopt.
          stallPos = pushed;
          stallAt = now;
          pendingJump = null;
        }
      } else {
        pendingJump = { pos: pushed, hits: 1 };
      }
    } else {
      // Coast: never adopt mid-track pushes. Each SMTC read jitters and
      // any adoption moves bar + timer backward/forward visibly.
      pendingJump = null;
    }
  }

  function paintMediaProgress() {
    const m = mediaState;
    if (!m) return;
    const dur = Number(m.duration_secs) || 0;
    let pos = Math.min(Math.max(mediaShownPos(), 0), dur || Infinity);
    // Track tail: pushes lag ~1s behind reality, so without this the bar
    // never visually completes before the next track starts. The label
    // floors to whole seconds, so snapping the last second is invisible.
    if (m.status === "playing" && dur > 0 && pos > dur - 1) pos = dur;
    const pct = dur > 0 ? (pos / dur * 100).toFixed(1) + "%" : "0%";
    mediaProgressFill.style.width = pct;
    mediaProgressKnob.style.left = pct;
    const label = fmtTime(pos);
    if (mediaPos.textContent !== label) mediaPos.textContent = label;
  }

  function mediaFrame() {
    mediaRaf = 0;
    if (!mediaOpen) return;
    paintMediaProgress();
    if (mediaState && mediaState.status === "playing") {
      mediaRaf = requestAnimationFrame(mediaFrame);
    }
  }

  function kickMediaFrame() {
    if (mediaOpen && !mediaRaf) mediaRaf = requestAnimationFrame(mediaFrame);
  }

  function renderMedia() {
    if (!mediaOpen) return;
    const m = mediaState;
    if (!m || !m.active) {
      closeMediaView();
      return;
    }
    // Discard pushes sampled before the last drag/switch — stale
    // in-flight snapshots must not move the bar backward.
    const sample = Number(m.sampled_ms) || 0;
    if (sample > 0 && sample < anchorFloor) return;
    // Reopening may render the cached snapshot before its refresh returns.
    // Keep the existing clock until a current sample arrives.
    if (!sample || Date.now() - sample <= 4000) {
      syncMediaAnchor(m);
      mediaLastPushAt = performance.now();
      mediaLastPushPos = Math.max(mediaShownPos(), 0);
    }
    mediaTitle.textContent = m.title || "Unknown track";
    mediaArtist.textContent = [m.artist, m.album].filter(Boolean).join(" — ");
    const playing = m.status === "playing";
    // The artwork is the record's centre label rather than a separate tile, so
    // every track spins and a session without art still shows a record. Both
    // variants share the label box, so switching between them never reflows.
    //
    // The platter ships `hidden` in the markup so it cannot flash before the
    // first media push; it has to be un-hidden here, on every push.
    mediaPlatter.classList.remove("hidden");
    if (m.art) {
      if (mediaDiscArt.getAttribute("src") !== m.art) mediaDiscArt.setAttribute("src", m.art);
      mediaDiscArt.classList.remove("hidden");
      mediaDiscInitials.classList.add("hidden");
    } else {
      mediaDiscArt.removeAttribute("src");
      mediaDiscArt.classList.add("hidden");
      mediaDiscInitials.classList.remove("hidden");
      // Seeded from the title so the label identifies the track; the artwork
      // is what usually carries that, and here there is none.
      const label = (m.title || "").trim();
      const initials = label ? label[0].toUpperCase() : "";
      if (mediaDiscInitials.textContent !== initials) mediaDiscInitials.textContent = initials;
    }
    mediaPlatter.classList.toggle("playing", playing);
    const dur = Number(m.duration_secs) || 0;
    const live = !!m.live;
    const seekable = !!m.seekable && !live;
    mediaLive.classList.toggle("hidden", !live);
    mediaDur.textContent = live ? "" : fmtTime(dur);
    mediaProgress.classList.toggle("locked", !seekable);
    mediaPlayIcon.classList.toggle("hidden", playing);
    mediaPauseIcon.classList.toggle("hidden", !playing);
    mediaEq.classList.toggle("paused", !playing);
    syncVolumeUi(m);
    renderMediaDots(m);
    paintMediaProgress();
    kickMediaFrame();
  }

  // Session switcher dots: one per live app, rebuilt only when the set
  // changes; active/playing classes refresh on every push.
  function renderMediaDots(m) {
    const list = Array.isArray(m.sessions) ? m.sessions : [];
    if (list.length < 2) {
      mediaDots.classList.add("hidden");
      mediaDots.replaceChildren();
      delete mediaDots.dataset.identity;
      return;
    }
    mediaDots.classList.remove("hidden");
    const identity = list.map((s) => s.key).join("|");
    if (mediaDots.dataset.identity !== identity) {
      mediaDots.dataset.identity = identity;
      mediaDots.replaceChildren();
      for (const s of list) {
        const dot = document.createElement("button");
        dot.type = "button";
        dot.dataset.key = s.key;
        dot.setAttribute("role", "tab");
        dot.addEventListener("click", (e) => {
          e.stopPropagation();
          // Fresh anchor on switch — the session-keyed track identity
          // re-adopts on the next push; clear now so nothing glides.
          // Pre-switch snapshots are stale: floor them out by sample time.
          mediaLastPushPos = mediaShownPos();
          mediaLastPushAt = performance.now();
          mediaAnchor.key = "";
          anchorFloor = Date.now();
          stallPos = null;
          stallHold = null;
          pendingJump = null;
          post("mediaSession", s.key);
        });
        mediaDots.appendChild(dot);
      }
    }
    for (const dot of mediaDots.children) {
      const entry = list.find((s) => s.key === dot.dataset.key);
      const label = entry ? (entry.title || entry.source || "Media") : "Media";
      dot.classList.toggle("dot-active", !!entry && entry.key === m.session_key);
      dot.classList.toggle("dot-playing", !!entry && !!entry.playing);
      dot.title = label + (entry && entry.playing ? " (playing)" : "");
      dot.setAttribute("aria-label", "Control " + (entry ? entry.source : "media"));
    }
  }

  function openMediaView() {
    if (mediaOpen || !mediaState || !mediaState.active) return;
    topPower.closeMenu();
    topPower.closeConfirm();
    hideContextMenu();
    mediaOpen = true;
    panel.classList.add("media-open");
    renderMedia();
    kickMediaFrame();
    postMediaResize();
    // Keep playback state fresh while the progress clock is visible.
    post("mediaRefresh");
    if (!mediaRefreshTimer) {
      mediaRefreshTimer = window.setInterval(() => {
        if (mediaOpen) post("mediaRefresh");
      }, 1000);
    }
  }

  function closeMediaView() {
    if (!mediaOpen) return;
    mediaOpen = false;
    if (mediaRefreshTimer) {
      window.clearInterval(mediaRefreshTimer);
      mediaRefreshTimer = 0;
    }
    if (mediaRaf) {
      cancelAnimationFrame(mediaRaf);
      mediaRaf = 0;
    }
    panel.classList.remove("media-open");
    // Deferred for the same reason as closing Chat.
    postMediaResize(2);
  }

  // Click/drag-to-seek on the progress bar. The anchor jumps
  // optimistically; the Rust push after the seek confirms it.
  const mediaProgress = $("media-progress");
  let seeking = false;

  function seekFromEvent(e) {
    const r = mediaProgress.getBoundingClientRect();
    if (!(r.width > 0)) return;
    // Locked bar (ad, live, unseekable): nothing to drag. The class
    // already blocks the pointer; this is belt-and-braces for keyboard.
    if (!mediaState?.seekable) return;
    const ratio = Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1);
    const lo = Number(mediaState.seek_min_secs) || 0;
    const hi = Number(mediaState.seek_max_secs) || 0;
    if (!(hi > lo)) return;
    const target = lo + ratio * (hi - lo);
    mediaAnchor = {
      key: mediaState ? mediaTrackKey(mediaState) : "",
      status: mediaState?.status || "",
      pos: target,
      at: performance.now(),
    };
    mediaLastPushAt = mediaAnchor.at;
    mediaLastPushPos = target;
    // Pre-seek snapshots are stale the moment the drag moves: floor them
    // out by sample time, coast optimistically through the round trip,
    // and drop any stall state from the old spot.
    anchorFloor = Date.now();
    settleUntil = performance.now() + 1200;
    stallPos = null;
    stallHold = null;
    pendingJump = null;
    paintMediaProgress();
    post("mediaSeek", Math.round(target * 1000));
  }

  mediaProgress.addEventListener("pointerdown", (e) => {
    if (!mediaState?.active) return;
    e.preventDefault();
    seeking = true;
    mediaProgress.classList.add("seeking");
    try { mediaProgress.setPointerCapture(e.pointerId); } catch (_) {}
    seekFromEvent(e);
  });
  mediaProgress.addEventListener("pointermove", (e) => {
    if (seeking) seekFromEvent(e);
  });
  const endSeek = () => {
    seeking = false;
    mediaProgress.classList.remove("seeking");
  };
  mediaProgress.addEventListener("pointerup", endSeek);
  mediaProgress.addEventListener("pointercancel", endSeek);

  document.getElementById("media-prev").addEventListener("click", () => post("mediaPrev"));
  document.getElementById("media-toggle").addEventListener("click", () => {
    // Optimistic flip — the Rust refresh corrects the icon within ~1s.
    const playing = mediaPlayIcon.classList.contains("hidden");
    mediaPlayIcon.classList.toggle("hidden", !playing);
    mediaPauseIcon.classList.toggle("hidden", playing);
    mediaEq.classList.toggle("paused", playing);
    post("mediaToggle");
  });
  document.getElementById("media-next").addEventListener("click", () => post("mediaNext"));

  // ── output volume (device endpoint; SMTC has no per-session knob) ──
  let volDragging = false;
  let volPostAt = 0;
  let volPending = null;

  function volumePct(m) {
    const v = Number(m?.volume);
    return Math.min(Math.max(Math.round((isFinite(v) ? v : 1) * 100), 0), 100);
  }

  function paintVolumeSlider(pct) {
    mediaVolumeSlider.value = String(pct);
    mediaVolumeSlider.title = "Volume " + pct;
    mediaVolumeSlider.style.setProperty("--vol", pct + "%");
  }

  function syncVolumeUi(m) {
    if (!m.volume_supported) {
      mediaVolumeInline.classList.add("hidden");
      return;
    }
    mediaVolumeInline.classList.remove("hidden");
    if (!volDragging) {
      paintVolumeSlider(volumePct(m));
    }
    const muted = !!m.muted;
    mediaVolIcon.classList.toggle("hidden", muted);
    mediaMuteIcon.classList.toggle("hidden", !muted);
  }

  function sendVolume(pct) {
    const now = performance.now();
    // Live-drag posts throttled to ~8/s; the trailing value always sends.
    if (now - volPostAt >= 120) {
      volPostAt = now;
      volPending = null;
      post("mediaVolume", pct);
    } else {
      volPending = pct;
      setTimeout(() => {
        if (volPending !== null && performance.now() - volPostAt >= 120) {
          volPostAt = performance.now();
          post("mediaVolume", volPending);
          volPending = null;
        }
      }, 130);
    }
  }

  function nudgeVolume(delta) {
    if (!mediaState?.volume_supported) return;
    const pct = Math.min(Math.max(Number(mediaVolumeSlider.value || 0) + delta, 0), 100);
    paintVolumeSlider(pct);
    sendVolume(pct);
  }

  mediaVolumeSlider.addEventListener("pointerdown", () => { volDragging = true; });
  window.addEventListener("pointerup", () => { volDragging = false; });
  mediaVolumeSlider.addEventListener("input", () => {
    const pct = Math.min(Math.max(Math.round(Number(mediaVolumeSlider.value) || 0), 0), 100);
    paintVolumeSlider(pct);
    sendVolume(pct);
  });
  mediaVolumeSlider.addEventListener("change", () => {
    volDragging = false;
    const pct = Math.min(Math.max(Math.round(Number(mediaVolumeSlider.value) || 0), 0), 100);
    volPostAt = 0;
    volPending = null;
    post("mediaVolume", pct);
  });
  document.getElementById("media-mute").addEventListener("click", () => {
    // Optimistic flip — the Rust refresh corrects the icon within ~1s.
    const nowMuted = mediaVolIcon.classList.contains("hidden");
    mediaVolIcon.classList.toggle("hidden", !nowMuted);
    mediaMuteIcon.classList.toggle("hidden", nowMuted);
    post("mediaMute");
  });

  // ── scrollbar idle fade ────────────────────────────────────
  // Thumb fades out after 1.4s without scroll/hover over the list;
  // reappears on activity.
  let scrollFadeTimer = null;
  function armScrollFade() {
    list.classList.remove("scroll-idle");
    clearTimeout(scrollFadeTimer);
    scrollFadeTimer = setTimeout(() => {
      list.classList.add("scroll-idle");
    }, 1400);
  }
  list.addEventListener("scroll", armScrollFade, { passive: true });
  list.addEventListener("mousemove", () => {
    document.body.classList.remove("keyboard-nav");
    armScrollFade();
  }, { passive: true });
  list.classList.add("scroll-idle");
})();
