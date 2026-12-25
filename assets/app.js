(() => {
  "use strict";

  const CaelUI = window.CaelUI;
  const BOOT = window.__BOOT__ || {};
  const BASE_ROW_HEIGHT = 26;
  const BASE_HEADER_HEIGHT = 30;
  const MAX_VIRTUAL_HEIGHT = 12_000_000;
  const OVERSCAN_ROWS = 12;
  const CHUNK_SIZE = 160;
  const FILTER_DEBOUNCE_MS = 180;

  const state = {
    docVersion: 0,
    queryId: 0,
    profileId: 0,
    summary: null,
    delimiterOverride: "auto",
    totalView: 0,
    sortCol: null,
    sortDesc: false,
    filterText: "",
    filterCol: null,
    caseSensitive: false,
    cache: new Map(), // view_row -> { num, cells }
    inFlightStart: -1,
    inFlightEnd: -1,
    selectedRow: -1,
    selectedCol: -1,
    profileOpen: false,
    profileLoadedForDoc: -1,
    filterTimer: 0,
    scrollRaf: 0,
    scrollEndTimer: 0,
    memoryTimer: 0,
    lastMetricsText: "",
    config: Object.assign({}, BOOT.config || {}),
    themes: Array.isArray(BOOT.themes) ? BOOT.themes : [],
    recentFiles: Array.isArray(BOOT.recentFiles) ? BOOT.recentFiles : [],
    isRegistered: Boolean(BOOT.isRegistered),
  };

  function getZoomPercent() {
    return Math.max(50, Math.min(250, Math.trunc(Number(state.config.zoomPercent) || 100)));
  }

  function getRowHeight() {
    return Math.max(20, Math.round(BASE_ROW_HEIGHT * (getZoomPercent() / 100)));
  }

  function setZoomPercent(next) {
    const z = Math.max(50, Math.min(250, Math.trunc(Number(next) || 100)));
    state.config.zoomPercent = z;
    applyConfigVisuals(state.config);
    renderToolbar();
    if (state.summary) renderVisibleRows();
    ipcSend("set_config", { key: "zoomPercent", value: z });
  }

  function adjustZoom(delta) {
    setZoomPercent(getZoomPercent() + delta);
  }

  function isFilterBarOpen() {
    const bar = el("find-bar");
    return Boolean(bar && !bar.classList.contains("hidden"));
  }

  function triggerReload() {
    if (!state.summary) return;
    CaelUI.spinIconButton(el("btn-reload"));
    ipcSend("reload", { doc_version: state.docVersion });
  }

  function setDelimiterChoice(value) {
    if (!state.summary) return;
    state.delimiterOverride = value;
    ipcSend("set_delimiter", {
      doc_version: state.docVersion,
      delimiter: value,
    });
  }

  function revealCurrentFile() {
    if (!state.summary) return;
    ipcSend("reveal_current_file", { doc_version: state.docVersion });
  }

  function copyFilePath() {
    if (!state.summary) return;
    const p = String(state.summary.path || state.summary.display_path || "");
    if (!p) return;
    copyToClipboard(p, "Copied file path.");
  }

  function syncMemoryPolling() {
    if (state.memoryTimer) {
      clearInterval(state.memoryTimer);
      state.memoryTimer = 0;
    }
    if (!state.config.showMemoryMetrics) {
      state.lastMetricsText = "";
      return;
    }
    ipcSend("request_memory_metrics");
    state.memoryTimer = setInterval(() => {
      ipcSend("request_memory_metrics");
    }, 5000);
  }

  function el(id) {
    return document.getElementById(id);
  }

  function ipcSend(action, payload) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(Object.assign({ action }, payload || {})));
    }
  }

  function formatNumber(n) {
    const v = Number(n);
    if (!Number.isFinite(v)) return "0";
    return v.toLocaleString();
  }

  function formatBytes(bytes) {
    const b = Number(bytes) || 0;
    if (b < 1024) return `${b} B`;
    if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
    if (b < 1024 * 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(1)} MB`;
    return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }

  function setBusy(busy, label) {
    const wrap = el("progress-wrap");
    const txt = el("progress-label");
    if (!wrap) return;
    if (busy) {
      if (txt) txt.textContent = label || "Working…";
      wrap.classList.remove("hidden");
    } else {
      wrap.classList.add("hidden");
    }
  }

  function applyConfigVisuals(cfg) {
    const root = document.documentElement;
    if (cfg.effectiveTheme) {
      root.setAttribute("data-theme", String(cfg.effectiveTheme));
    }
    if (cfg.themeMode) {
      root.setAttribute("data-theme-mode", String(cfg.themeMode));
    }
    root.setAttribute("data-contrast", cfg.boostContrast ? "high" : "standard");
    root.setAttribute("data-backdrop-blur", cfg.backdropBlur ? "on" : "off");
    const zoom = getZoomPercent();
    const scale = zoom / 100;
    root.style.setProperty("--csv-font-scale", String(scale));
    root.style.setProperty(
      "--csv-row-height",
      `${Math.max(20, Math.round(BASE_ROW_HEIGHT * scale))}px`,
    );
    root.style.setProperty(
      "--csv-header-height",
      `${Math.max(24, Math.round(BASE_HEADER_HEIGHT * scale))}px`,
    );
    if (typeof cfg.themeCss === "string") {
      const styleEl = el("cael-theme-css");
      if (styleEl) styleEl.textContent = cfg.themeCss;
    }
  }

  function renderRecentFiles() {
    const wrap = el("recent-files-wrap");
    const list = el("recent-files-list");
    if (!wrap || !list) return;
    list.textContent = "";
    if (!state.recentFiles || state.recentFiles.length === 0) {
      wrap.classList.add("hidden");
      return;
    }
    wrap.classList.remove("hidden");
    state.recentFiles.forEach((item) => {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "recent-file-btn";
      const display = String(item.displayPath || item.path || "");
      const parts = display.split(/[\\/]/);
      const baseName = parts[parts.length - 1] || display;

      const nameSpan = document.createElement("span");
      nameSpan.className = "recent-file-name";
      nameSpan.textContent = baseName;

      const pathSpan = document.createElement("span");
      pathSpan.className = "recent-file-path";
      pathSpan.textContent = display;

      btn.appendChild(nameSpan);
      btn.appendChild(pathSpan);
      btn.addEventListener("click", () => {
        ipcSend("open_path", { path: String(item.path || "") });
      });
      li.appendChild(btn);
      list.appendChild(li);
    });
  }

  function getRecentDisplayParts(item) {
    const display = String(item.displayPath || item.path || "");
    const parts = display.split(/[\\/]/);
    const baseName = parts[parts.length - 1] || display;
    return { display, baseName };
  }

  function buildFileMenuItems() {
    const hasDoc = Boolean(state.summary);
    const revealLabel = BOOT.isWindows === false ? "Reveal in File Manager" : "Reveal in Explorer";
    const items = [
      {
        label: "Open File…",
        shortcut: "Ctrl+O",
        shortcutAria: "Control+O",
        onClick: () => ipcSend("open_dialog"),
      },
      {
        label: "Reload",
        shortcut: "Ctrl+R",
        shortcutAria: "Control+R",
        disabled: !hasDoc,
        onClick: () => triggerReload(),
      },
      {
        label: "Export Filtered CSV…",
        disabled: !hasDoc,
        onClick: () => {
          if (state.summary) {
            ipcSend("export_csv", {
              doc_version: state.docVersion,
              query_id: state.queryId,
            });
          }
        },
      },
      {
        label: revealLabel,
        disabled: !hasDoc,
        onClick: () => revealCurrentFile(),
      },
      { type: "divider" },
      { type: "section", label: "Recent Files" },
    ];

    if (state.recentFiles && state.recentFiles.length > 0) {
      state.recentFiles.forEach((item) => {
        const { display, baseName } = getRecentDisplayParts(item);
        items.push({
          label: baseName,
          title: display,
          onClick: () => ipcSend("open_path", { path: String(item.path || "") }),
        });
      });
    } else {
      items.push({ label: "No recent files", disabled: true });
    }

    items.push(
      {
        label: "Clear Recent Files",
        disabled: !state.recentFiles || state.recentFiles.length === 0,
        onClick: () => ipcSend("clear_recent_files"),
      },
      { type: "divider" },
      {
        label: "Preferences…",
        shortcut: "Ctrl+,",
        shortcutAria: "Control+Comma",
        onClick: () => openPreferences(),
      },
      { type: "divider" },
      {
        label: "Exit",
        shortcut: "Alt+F4",
        shortcutAria: "Alt+F4",
        onClick: () => ipcSend("close_window"),
      },
    );
    return items;
  }

  function buildEditMenuItems() {
    const hasDoc = Boolean(state.summary);
    const hasRow = hasDoc && state.selectedRow >= 0;
    const hasCell = hasRow && state.selectedCol >= 0;
    return [
      {
        label: "Copy Cell (Safe)",
        disabled: !hasCell,
        onClick: () => {
          ipcSend("copy_cell", {
            doc_version: state.docVersion,
            query_id: state.queryId,
            view_row: state.selectedRow,
            col: state.selectedCol,
            safe: true,
          });
        },
      },
      {
        label: "Copy Cell (Raw)",
        disabled: !hasCell,
        onClick: () => {
          ipcSend("copy_cell", {
            doc_version: state.docVersion,
            query_id: state.queryId,
            view_row: state.selectedRow,
            col: state.selectedCol,
            safe: false,
          });
        },
      },
      {
        label: "Copy Row (CSV Safe)",
        disabled: !hasRow,
        onClick: () => {
          ipcSend("copy_row", {
            doc_version: state.docVersion,
            query_id: state.queryId,
            view_row: state.selectedRow,
            safe: true,
          });
        },
      },
      {
        label: "Copy File Path",
        disabled: !hasDoc,
        onClick: () => copyFilePath(),
      },
      { type: "divider" },
      {
        label: "Filter Table…",
        shortcut: "Ctrl+F",
        shortcutAria: "Control+F",
        onClick: () => toggleFilterBar(true),
      },
    ];
  }

  function buildViewMenuItems() {
    const hasDoc = Boolean(state.summary);
    const hasHeader = Boolean(state.summary?.has_header);
    const curMode = String(state.config.themeMode || "system");
    const delimChoices = [
      ["auto", "Auto"],
      [",", "Comma (,)"],
      ["tab", "Tab (\\t)"],
      [";", "Semicolon (;)"],
      ["|", "Pipe (|)"],
    ];

    return [
      {
        label: "Command Palette…",
        shortcut: "Ctrl+K",
        shortcutAria: "Control+K",
        onClick: () => openPalette(),
      },
      { type: "divider" },
      {
        label: "Column Profile",
        role: "menuitemcheckbox",
        checked: state.profileOpen,
        disabled: !hasDoc,
        onClick: () => toggleProfilePanel(),
      },
      {
        label: "First Row is Header",
        role: "menuitemcheckbox",
        checked: hasHeader,
        disabled: !hasDoc,
        onClick: () => {
          if (state.summary) {
            ipcSend("set_has_header", {
              doc_version: state.docVersion,
              has_header: !state.summary.has_header,
            });
          }
        },
      },
      { type: "section", label: "Delimiter" },
      ...delimChoices.map(([val, label]) => ({
        label,
        role: "menuitemradio",
        checked: state.delimiterOverride === val,
        disabled: !hasDoc,
        onClick: () => setDelimiterChoice(val),
      })),
      { type: "divider" },
      {
        label: "Zoom In",
        shortcut: "Ctrl+=",
        shortcutAria: "Control+Equal",
        onClick: () => adjustZoom(10),
      },
      {
        label: "Zoom Out",
        shortcut: "Ctrl+-",
        shortcutAria: "Control+Minus",
        onClick: () => adjustZoom(-10),
      },
      {
        label: "Reset Zoom",
        shortcut: "Ctrl+0",
        shortcutAria: "Control+0",
        onClick: () => setZoomPercent(100),
      },
      { type: "divider" },
      { type: "section", label: "Theme Mode" },
      ...["system", "light", "dark"].map((mode) => ({
        label: mode === "light" ? "Light" : mode === "dark" ? "Dark" : "System",
        role: "menuitemradio",
        checked: curMode === mode,
        onClick: () => {
          state.config.themeMode = mode;
          ipcSend("set_config", { key: "themeMode", value: mode });
        },
      })),
      { type: "divider" },
      {
        label: "Always on Top",
        role: "menuitemcheckbox",
        checked: Boolean(state.config.alwaysOnTop),
        shortcut: "Ctrl+Shift+P",
        shortcutAria: "Control+Shift+P",
        onClick: () => ipcSend("toggle_always_on_top"),
      },
      {
        label: "Show Memory Metrics",
        role: "menuitemcheckbox",
        checked: Boolean(state.config.showMemoryMetrics),
        onClick: () => {
          const next = !state.config.showMemoryMetrics;
          state.config.showMemoryMetrics = next;
          ipcSend("set_config", { key: "showMemoryMetrics", value: next });
        },
      },
    ];
  }

  function openToolbarMenu(kind, anchorId, focusFirst) {
    if (kind === "file") {
      CaelUI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: "File menu",
        focusFirst,
        items: buildFileMenuItems(),
      });
    } else if (kind === "edit") {
      CaelUI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: "Edit menu",
        focusFirst,
        items: buildEditMenuItems(),
      });
    } else if (kind === "view") {
      CaelUI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: "View menu",
        focusFirst,
        items: buildViewMenuItems(),
      });
    }
  }

  function buildDocRightControls() {
    if (!state.summary) return [];

    const delimGroup = document.createElement("div");
    delimGroup.className = "tb-inline-group";

    const delimLabel = document.createElement("label");
    delimLabel.className = "tb-inline-label";
    delimLabel.setAttribute("for", "sel-delimiter");
    delimLabel.textContent = "Delim";

    const delimSelect = document.createElement("select");
    delimSelect.id = "sel-delimiter";
    delimSelect.className = "tb-select";
    delimSelect.title = "Delimiter";
    delimSelect.setAttribute("aria-label", "Delimiter");
    [
      ["auto", "Auto"],
      [",", "Comma (,)"],
      ["tab", "Tab (\\t)"],
      [";", "Semicolon (;)"],
      ["|", "Pipe (|)"],
    ].forEach(([val, text]) => {
      const opt = document.createElement("option");
      opt.value = val;
      opt.textContent = text;
      delimSelect.appendChild(opt);
    });
    delimSelect.value = state.delimiterOverride;
    delimSelect.addEventListener("change", (e) => {
      setDelimiterChoice(e.target.value);
    });

    delimGroup.appendChild(delimLabel);
    delimGroup.appendChild(delimSelect);

    const hasHeader = Boolean(state.summary.has_header);
    const headerBtn = {
      id: "btn-header-toggle",
      label: "Header",
      title: "Toggle first row as header",
      ariaLabel: "First row is header",
      ariaPressed: hasHeader,
      active: hasHeader,
      onClick: () => {
        if (!state.summary) return;
        ipcSend("set_has_header", {
          doc_version: state.docVersion,
          has_header: !state.summary.has_header,
        });
      },
    };

    return [delimGroup, headerBtn];
  }

  function renderToolbar() {
    const toolbarEl = el("toolbar");
    if (!toolbarEl) return;
    const hasDoc = Boolean(state.summary);
    const filterOpen = isFilterBarOpen();

    CaelUI.renderStandardToolbar(toolbarEl, {
      menus: [
        { id: "file", kind: "file", label: "File", title: "File menu" },
        { id: "edit", kind: "edit", label: "Edit", title: "Edit menu" },
        { id: "view", kind: "view", label: "View", title: "View menu" },
      ],
      onOpenMenu: openToolbarMenu,
      onCommands: () => openPalette(),
      onAbout: () => openAbout(),
      quickActions: [
        {
          id: "btn-reload",
          icon: "reload",
          title: "Reload file (Ctrl+R / F5)",
          ariaLabel: "Reload file",
          disabled: !hasDoc,
          onClick: () => triggerReload(),
        },
        {
          id: "btn-profile-toggle",
          icon: "toc",
          label: "Profile",
          title: "Toggle Column Profile sidebar",
          ariaLabel: "Column Profile",
          ariaExpanded: state.profileOpen,
          ariaPressed: state.profileOpen,
          active: state.profileOpen,
          disabled: !hasDoc,
          onClick: () => toggleProfilePanel(),
        },
        {
          id: "btn-filter-toggle",
          icon: "search",
          label: "Filter",
          title: "Filter table (Ctrl+F)",
          ariaLabel: "Filter table",
          ariaExpanded: filterOpen,
          ariaPressed: filterOpen,
          active: filterOpen,
          onClick: () => toggleFilterBar(),
        },
      ],
      rightControls: buildDocRightControls(),
      zoom: {
        percent: getZoomPercent(),
        onOut: () => adjustZoom(-10),
        onReset: () => setZoomPercent(100),
        onIn: () => adjustZoom(10),
      },
      theme: {
        mode: String(state.config.themeMode || "system"),
        onCycle: () => ipcSend("cycle_theme_mode"),
      },
      pin: {
        active: Boolean(state.config.alwaysOnTop),
        onToggle: () => ipcSend("toggle_always_on_top"),
      },
    });
  }

  function updateStatusBar() {
    const barEl = el("status-bar");
    const sum = state.summary;
    const filterCount = el("find-count");
    const showMetrics = Boolean(state.config.showMemoryMetrics);

    if (!sum) {
      if (filterCount) filterCount.textContent = "0 / 0";
      CaelUI.renderStandardStatusBar(barEl, {
        showMetrics,
        metricsText: state.lastMetricsText,
        leftItems: [],
        rightItems: [],
      });
      return;
    }

    const total = sum.data_row_count || 0;
    if (filterCount) {
      filterCount.textContent = `${formatNumber(state.totalView)} / ${formatNumber(total)}`;
    }

    const diag = sum.diagnostics || {};
    const leftItems = [
      {
        id: "sb-encoding",
        text: diag.has_bom ? "UTF-8 BOM" : "UTF-8",
        sepBefore: showMetrics,
      },
    ];

    if (diag.line_ending && diag.line_ending !== "none") {
      leftItems.push({
        text: String(diag.line_ending).toUpperCase(),
        sepBefore: true,
      });
    }

    if (sum.delimiter_label) {
      leftItems.push({
        id: "sb-delim",
        text: sum.delimiter_label,
        sepBefore: true,
      });
    }

    const warnings = [];
    if (diag.invalid_utf8_bytes_replaced > 0) {
      warnings.push(`${diag.invalid_utf8_bytes_replaced} invalid UTF-8`);
    }
    if (diag.unclosed_quote_recovered) {
      warnings.push("unclosed quote");
    }
    if (diag.ragged_row_count > 0) {
      warnings.push(`${formatNumber(diag.ragged_row_count)} ragged`);
    }
    if (diag.had_bidi_controls) {
      warnings.push("BiDi chars");
    }
    if (diag.column_limit_hit) {
      warnings.push("col limit hit");
    }
    if (diag.field_truncated) {
      warnings.push("field truncated");
    }

    if (warnings.length > 0) {
      leftItems.push({
        id: "sb-warnings",
        text: `⚠ ${warnings.join(", ")}`,
        extraClass: "sb-warning",
        sepBefore: true,
      });
    }

    const rowPart =
      state.totalView !== total
        ? `${formatNumber(state.totalView)} / ${formatNumber(total)} rows`
        : `${formatNumber(total)} rows`;
    const colPart = `${formatNumber(sum.col_count || 0)} cols`;
    const sizePart = formatBytes(sum.file_size || 0);

    const rightItems = [
      {
        id: "sb-summary",
        text: `${rowPart} · ${colPart} · ${sizePart}`,
        mono: true,
        title: sum.display_path || sum.path || "",
      },
    ];

    CaelUI.renderStandardStatusBar(barEl, {
      showMetrics,
      metricsText: state.lastMetricsText,
      leftItems,
      rightItems,
    });
  }

  function populateFilterColumns() {
    const sel = el("filter-col");
    if (!sel || !state.summary) return;
    const prev = sel.value;
    sel.textContent = "";
    const allOpt = document.createElement("option");
    allOpt.value = "all";
    allOpt.textContent = "All columns";
    sel.appendChild(allOpt);

    const headers = state.summary.display_headers || state.summary.headers || [];
    headers.forEach((h, idx) => {
      const opt = document.createElement("option");
      opt.value = String(idx);
      opt.textContent = `${idx + 1}: ${String(h || `Column ${idx + 1}`)}`;
      sel.appendChild(opt);
    });

    if (prev !== "all" && Number(prev) < headers.length) {
      sel.value = prev;
    } else {
      sel.value = "all";
      state.filterCol = null;
    }
  }

  function renderTableHeader() {
    const thead = el("table-head");
    const caption = el("table-caption");
    if (!thead || !state.summary) return;
    if (caption) {
      caption.textContent = `${state.summary.display_name || "CSV table"} — ${formatNumber(state.totalView)} rows, ${formatNumber(state.summary.col_count || 0)} columns`;
    }

    thead.textContent = "";
    const tr = document.createElement("tr");

    const rnTh = document.createElement("th");
    rnTh.scope = "col";
    rnTh.className = "col-rownum";
    rnTh.textContent = "#";
    tr.appendChild(rnTh);

    const headers = state.summary.display_headers || state.summary.headers || [];
    const colCount = state.summary.col_count || headers.length;
    for (let c = 0; c < colCount; c++) {
      const th = document.createElement("th");
      th.scope = "col";
      if (state.sortCol === c) {
        th.setAttribute("aria-sort", state.sortDesc ? "descending" : "ascending");
      }

      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "csv-sort-btn";
      btn.setAttribute("aria-description", "Sortable");

      const labelText = String(headers[c] || `Column ${c + 1}`);
      const labelSpan = document.createElement("span");
      labelSpan.className = "csv-th-label";
      labelSpan.textContent = labelText;
      btn.title = labelText;

      const glyph = document.createElement("span");
      glyph.className = "csv-sort-glyph";
      glyph.setAttribute("aria-hidden", "true");

      btn.appendChild(labelSpan);
      btn.appendChild(glyph);

      const colIdx = c;
      btn.addEventListener("click", () => {
        toggleSort(colIdx, labelText);
      });

      th.appendChild(btn);
      tr.appendChild(th);
    }

    thead.appendChild(tr);
  }

  function toggleSort(colIdx, labelText) {
    if (!state.summary) return;
    if (state.sortCol === colIdx) {
      if (!state.sortDesc) {
        state.sortDesc = true;
      } else {
        state.sortCol = null;
        state.sortDesc = false;
      }
    } else {
      state.sortCol = colIdx;
      state.sortDesc = false;
    }
    renderTableHeader();
    if (state.sortCol === null) {
      CaelUI.announce(`Cleared sort on ${labelText}`);
    } else {
      CaelUI.announce(
        `Sorted by ${labelText}, ${state.sortDesc ? "descending" : "ascending"}`,
      );
    }
    runQuery();
  }

  function runQuery() {
    if (!state.summary) return;
    state.queryId += 1;
    state.cache.clear();
    state.inFlightStart = -1;
    state.inFlightEnd = -1;
    ipcSend("query", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      filter_text: state.filterText,
      filter_column: state.filterCol,
      sort_column: state.sortCol,
      sort_desc: state.sortDesc,
      case_sensitive: state.caseSensitive,
    });
  }

  function getVirtualMetrics() {
    const rowHeight = getRowHeight();
    const total = state.totalView;
    const rawHeight = total * rowHeight;
    const scale = rawHeight > MAX_VIRTUAL_HEIGHT ? MAX_VIRTUAL_HEIGHT / rawHeight : 1;
    const virtualHeight = Math.min(rawHeight, MAX_VIRTUAL_HEIGHT);
    return { total, rowHeight, rawHeight, virtualHeight, scale };
  }

  function computeVisibleWindow() {
    const viewport = el("table-viewport");
    const { total, rowHeight, virtualHeight, scale } = getVirtualMetrics();
    if (!viewport || total === 0) {
      return { start: 0, end: 0, topPx: 0, bottomPx: 0 };
    }
    const maxScroll = Math.max(0, virtualHeight - viewport.clientHeight);
    const scrollTop = Math.max(0, Math.min(viewport.scrollTop, maxScroll));
    const logicalScrollTop = scale > 0 ? scrollTop / scale : 0;
    const firstVisible = Math.floor(logicalScrollTop / rowHeight);
    const visibleCount = Math.ceil((viewport.clientHeight || 600) / rowHeight) + 2;
    const start = Math.max(0, firstVisible - OVERSCAN_ROWS);
    const end = Math.min(total, firstVisible + visibleCount + OVERSCAN_ROWS);
    const renderedPx = (end - start) * rowHeight;
    const topPx = Math.max(0, Math.round(start * rowHeight * scale));
    const bottomPx = Math.max(0, Math.round(virtualHeight - topPx - renderedPx * scale));
    return { start, end, topPx, bottomPx };
  }

  function requestMissingRows(start, end) {
    if (!state.summary || start >= end) return;
    let firstMiss = -1;
    let lastMiss = -1;
    for (let r = start; r < end; r++) {
      if (!state.cache.has(r)) {
        if (firstMiss === -1) firstMiss = r;
        lastMiss = r;
      }
    }
    if (firstMiss === -1) return;
    const reqStart = Math.max(0, firstMiss - 20);
    const reqEnd = Math.min(state.totalView, Math.max(lastMiss + 40, reqStart + CHUNK_SIZE));
    if (reqStart >= state.inFlightStart && reqEnd <= state.inFlightEnd) {
      return;
    }
    state.inFlightStart = reqStart;
    state.inFlightEnd = reqEnd;
    ipcSend("request_rows", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      start: reqStart,
      count: reqEnd - reqStart,
    });
  }

  function updateCellInspector() {
    const coordEl = el("inspector-coord");
    const valEl = el("inspector-value");
    const btnSafe = el("btn-copy-cell-safe");
    const btnRaw = el("btn-copy-cell-raw");
    const btnRow = el("btn-copy-row-safe");

    if (!state.summary || state.selectedRow < 0 || state.selectedCol < 0) {
      if (coordEl) coordEl.textContent = "No cell selected";
      if (valEl) valEl.value = "";
      if (btnSafe) btnSafe.disabled = true;
      if (btnRaw) btnRaw.disabled = true;
      if (btnRow) btnRow.disabled = true;
      return;
    }

    const rowEntry = state.cache.get(state.selectedRow);
    const headers = state.summary.display_headers || state.summary.headers || [];
    const colName = String(headers[state.selectedCol] || `Column ${state.selectedCol + 1}`);
    const rowNum = rowEntry ? rowEntry.num : state.selectedRow + 1;
    const cellVal =
      rowEntry && Array.isArray(rowEntry.cells)
        ? String(rowEntry.cells[state.selectedCol] ?? "")
        : "";

    if (coordEl) coordEl.textContent = `Row ${formatNumber(rowNum)} · ${colName}`;
    if (valEl) valEl.value = cellVal;
    if (btnSafe) btnSafe.disabled = false;
    if (btnRaw) btnRaw.disabled = false;
    if (btnRow) btnRow.disabled = false;
  }

  function renderVisibleRows() {
    const tbody = el("table-body");
    if (!tbody || !state.summary) return;

    const colCount = Math.max(1, state.summary.col_count || 1);
    const totalCols = colCount + 1;
    const { start, end, topPx, bottomPx } = computeVisibleWindow();

    requestMissingRows(start, end);

    const frag = document.createDocumentFragment();
    if (state.totalView === 0) {
      const emptyTr = document.createElement("tr");
      emptyTr.className = "csv-empty-results";
      const emptyTd = document.createElement("td");
      emptyTd.colSpan = totalCols;
      emptyTd.textContent = state.filterText
        ? "No rows match the current filter."
        : "This file contains no data rows.";
      emptyTr.appendChild(emptyTd);
      frag.appendChild(emptyTr);
      tbody.textContent = "";
      tbody.appendChild(frag);
      return;
    }

    if (topPx > 0) {
      const topTr = document.createElement("tr");
      topTr.className = "csv-spacer-row";
      topTr.setAttribute("aria-hidden", "true");
      const topTd = document.createElement("td");
      topTd.colSpan = totalCols;
      topTd.style.height = `${topPx}px`;
      topTr.appendChild(topTd);
      frag.appendChild(topTr);
    }

    for (let v = start; v < end; v++) {
      const entry = state.cache.get(v);
      const tr = document.createElement("tr");
      tr.className = "csv-row";
      tr.setAttribute("data-view-row", String(v));

      const rnTd = document.createElement("td");
      rnTd.className = "col-rownum";
      rnTd.textContent = entry ? formatNumber(entry.num) : "…";
      tr.appendChild(rnTd);

      const cells = entry ? entry.cells : [];
      for (let c = 0; c < colCount; c++) {
        const td = document.createElement("td");
        const val = entry ? String(cells[c] ?? "") : "";
        td.textContent = val;
        td.tabIndex = -1;
        if (val) td.title = val;
        if (v === state.selectedRow && c === state.selectedCol) {
          td.classList.add("cell-selected");
        }
        const rowIdx = v;
        const colIdx = c;
        td.addEventListener("click", () => {
          selectCell(rowIdx, colIdx, td);
        });
        tr.appendChild(td);
      }

      frag.appendChild(tr);
    }

    if (bottomPx > 0) {
      const botTr = document.createElement("tr");
      botTr.className = "csv-spacer-row";
      botTr.setAttribute("aria-hidden", "true");
      const botTd = document.createElement("td");
      botTd.colSpan = totalCols;
      botTd.style.height = `${bottomPx}px`;
      botTr.appendChild(botTd);
      frag.appendChild(botTr);
    }

    tbody.textContent = "";
    tbody.appendChild(frag);
  }

  function selectCell(viewRow, colIdx, tdEl) {
    const prev = document.querySelector(".csv-table tbody td.cell-selected");
    if (prev) prev.classList.remove("cell-selected");
    state.selectedRow = viewRow;
    state.selectedCol = colIdx;
    if (tdEl) {
      tdEl.classList.add("cell-selected");
      tdEl.focus({ preventScroll: true });
    }
    updateCellInspector();
  }

  function renderProfile(profile) {
    const body = el("profile-body");
    if (!body) return;
    body.textContent = "";

    if (!profile || !Array.isArray(profile.columns) || profile.columns.length === 0) {
      const p = document.createElement("p");
      p.className = "prefs-desc";
      p.textContent = "No columns to profile.";
      body.appendChild(p);
      return;
    }

    if (profile.profile_truncated) {
      const note = document.createElement("div");
      note.className = "profile-note";
      note.textContent = `Showing first ${profile.columns.length} of ${profile.col_count} columns.`;
      body.appendChild(note);
    }

    profile.columns.forEach((col) => {
      const card = document.createElement("article");
      card.className = "profile-col-card";

      const head = document.createElement("div");
      head.className = "profile-col-head";

      const name = document.createElement("span");
      name.className = "profile-col-name";
      name.textContent = col.name || `Column ${col.index + 1}`;
      name.title = name.textContent;

      const badge = document.createElement("span");
      badge.className = "profile-type-badge";
      badge.textContent = String(col.inferred_type || "Empty");

      head.appendChild(name);
      head.appendChild(badge);
      card.appendChild(head);

      const grid = document.createElement("div");
      grid.className = "profile-stats-grid";
      const distinctText = col.is_capped
        ? `${formatNumber(col.distinct_count)}+ (cap)`
        : formatNumber(col.distinct_count);
      const stats = [
        ["Non-empty", formatNumber(col.non_empty)],
        ["Empty", formatNumber(col.null_count)],
        ["Distinct", distinctText],
      ];
      if (col.min !== null && col.min !== undefined) {
        stats.push(["Min", String(col.min)]);
        stats.push(["Max", String(col.max)]);
        stats.push(["Mean", Number(col.mean).toFixed(2)]);
      }
      stats.forEach(([label, val]) => {
        const div = document.createElement("div");
        const k = document.createElement("span");
        k.textContent = `${label}: `;
        const v = document.createElement("span");
        v.className = "profile-stat-val";
        v.textContent = val;
        div.appendChild(k);
        div.appendChild(v);
        grid.appendChild(div);
      });
      card.appendChild(grid);

      if (Array.isArray(col.top_values) && col.top_values.length > 0) {
        const ul = document.createElement("ul");
        ul.className = "profile-top-list";
        col.top_values.forEach((tv) => {
          const li = document.createElement("li");
          li.className = "profile-top-item";
          const valSpan = document.createElement("span");
          valSpan.className = "profile-top-val";
          valSpan.textContent = tv.value === "" ? "(empty)" : tv.value;
          valSpan.title = valSpan.textContent;
          const cntSpan = document.createElement("span");
          cntSpan.className = "profile-top-cnt";
          cntSpan.textContent = formatNumber(tv.count);
          li.appendChild(valSpan);
          li.appendChild(cntSpan);
          ul.appendChild(li);
        });
        card.appendChild(ul);
      }

      body.appendChild(card);
    });
  }

  function toggleProfilePanel(forceOpen) {
    const panel = el("profile-panel");
    if (!panel || !state.summary) return;
    const next = typeof forceOpen === "boolean" ? forceOpen : !state.profileOpen;
    state.profileOpen = next;
    panel.classList.toggle("hidden", !next);
    renderToolbar();
    if (next && state.profileLoadedForDoc !== state.docVersion) {
      state.profileId += 1;
      const body = el("profile-body");
      if (body) {
        body.textContent = "Computing column profiles…";
      }
      ipcSend("request_profile", {
        doc_version: state.docVersion,
        profile_id: state.profileId,
      });
    }
  }

  function toggleFilterBar(forceOpen) {
    const bar = el("find-bar");
    if (!bar) return;
    const isHidden = bar.classList.contains("hidden");
    const next = typeof forceOpen === "boolean" ? forceOpen : isHidden;
    bar.classList.toggle("hidden", !next);
    renderToolbar();
    if (next) {
      el("find-input")?.focus();
      el("find-input")?.select();
    }
  }

  function copyToClipboard(text, toastMsg) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(text).then(
        () => CaelUI.showToast(toastMsg || "Copied."),
        () => fallbackCopy(text, toastMsg),
      );
    } else {
      fallbackCopy(text, toastMsg);
    }
  }

  function fallbackCopy(text, toastMsg) {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    try {
      document.execCommand("copy");
      CaelUI.showToast(toastMsg || "Copied.");
    } catch (_err) {
      CaelUI.showToast("Copy failed.");
    }
    ta.remove();
  }

  function openPreferences() {
    const themeOptionsHtml = state.themes
      .map((t) => {
        const sel = t.id === state.config.colorTheme ? " selected" : "";
        return `<option value="${CaelUI.escapeHtml(t.id)}"${sel}>${CaelUI.escapeHtml(t.name)}</option>`;
      })
      .join("");

    CaelUI.openPrefsModal({
      title: "Preferences",
      categories: [
        {
          id: "appearance",
          label: "Appearance",
          html: `
            <h3 class="prefs-section-title">Theme &amp; Contrast</h3>
            <div class="prefs-row">
              <div class="prefs-row-label">Theme mode</div>
              <div class="seg-group three" role="group" aria-label="Theme mode">
                <button class="seg-btn${state.config.themeMode === "system" ? " active cael-active" : ""}" data-pref-mode="system" type="button">System</button>
                <button class="seg-btn${state.config.themeMode === "light" ? " active cael-active" : ""}" data-pref-mode="light" type="button">Light</button>
                <button class="seg-btn${state.config.themeMode === "dark" ? " active cael-active" : ""}" data-pref-mode="dark" type="button">Dark</button>
              </div>
            </div>
            <div class="prefs-row">
              <label class="prefs-row-label" for="pref-color-theme">Color theme</label>
              <select class="pop-select" id="pref-color-theme">${themeOptionsHtml}</select>
            </div>
            <div class="prefs-row">
              <label class="pop-check"><input id="pref-boost-contrast" type="checkbox"${state.config.boostContrast ? " checked" : ""}><span>Boost UI contrast (WCAG 2.1 AA)</span></label>
              <label class="pop-check"><input id="pref-backdrop-blur" type="checkbox"${state.config.backdropBlur ? " checked" : ""}><span>Modal backdrop blur</span></label>
              <label class="pop-check"><input id="pref-titlebar-color" type="checkbox"${state.config.matchTitlebarColor ? " checked" : ""}><span>Match window titlebar to theme</span></label>
            </div>
            <div class="prefs-row">
              <div class="prefs-row-label">Table font scale</div>
              <div class="prefs-actions-row">
                <button class="about-btn" id="pref-zoom-out" type="button">−</button>
                <span id="pref-zoom-val" class="sb-mono">${CaelUI.escapeHtml(String(state.config.zoomPercent || 100))}%</span>
                <button class="about-btn" id="pref-zoom-in" type="button">+</button>
                <button class="about-btn" id="pref-zoom-reset" type="button">Reset</button>
              </div>
            </div>
          `,
          onMount: (panel, ctx) => {
            panel.querySelectorAll("[data-pref-mode]").forEach((btn) => {
              btn.addEventListener("click", () => {
                const mode = btn.getAttribute("data-pref-mode");
                state.config.themeMode = mode;
                ipcSend("set_config", { key: "themeMode", value: mode });
                ctx.rerender();
              });
            });
            panel.querySelector("#pref-color-theme")?.addEventListener("change", (e) => {
              const val = e.target.value;
              state.config.colorTheme = val;
              ipcSend("set_config", { key: "colorTheme", value: val });
            });
            panel.querySelector("#pref-boost-contrast")?.addEventListener("change", (e) => {
              state.config.boostContrast = e.target.checked;
              ipcSend("set_config", { key: "boostContrast", value: e.target.checked });
            });
            panel.querySelector("#pref-backdrop-blur")?.addEventListener("change", (e) => {
              state.config.backdropBlur = e.target.checked;
              ipcSend("set_config", { key: "backdropBlur", value: e.target.checked });
            });
            panel.querySelector("#pref-titlebar-color")?.addEventListener("change", (e) => {
              state.config.matchTitlebarColor = e.target.checked;
              ipcSend("set_config", { key: "matchTitlebarColor", value: e.target.checked });
            });
            const setZoom = (next) => {
              setZoomPercent(next);
              const lbl = panel.querySelector("#pref-zoom-val");
              if (lbl) lbl.textContent = `${getZoomPercent()}%`;
            };
            panel.querySelector("#pref-zoom-out")?.addEventListener("click", () => {
              setZoom(getZoomPercent() - 10);
            });
            panel.querySelector("#pref-zoom-in")?.addEventListener("click", () => {
              setZoom(getZoomPercent() + 10);
            });
            panel.querySelector("#pref-zoom-reset")?.addEventListener("click", () => {
              setZoom(100);
            });
          },
        },
        {
          id: "behavior",
          label: "Behavior",
          html: `
            <h3 class="prefs-section-title">CSV Defaults</h3>
            <div class="prefs-row">
              <label class="pop-check"><input id="pref-header-default" type="checkbox"${state.config.hasHeaderDefault ? " checked" : ""}><span>Treat first row as column headers by default</span></label>
              <label class="pop-check"><input id="pref-always-on-top" type="checkbox"${state.config.alwaysOnTop ? " checked" : ""}><span>Always on top (Ctrl+Shift+P)</span></label>
            </div>
            <div class="prefs-row">
              <div class="prefs-desc">Open your configuration folder for custom themes or <code>custom.css</code>.</div>
              <div class="prefs-actions-row">
                <button class="about-btn" id="pref-open-cfg-dir" type="button">Open Config Folder</button>
              </div>
            </div>
          `,
          onMount: (panel) => {
            panel.querySelector("#pref-header-default")?.addEventListener("change", (e) => {
              state.config.hasHeaderDefault = e.target.checked;
              ipcSend("set_config", { key: "hasHeaderDefault", value: e.target.checked });
            });
            panel.querySelector("#pref-always-on-top")?.addEventListener("change", (e) => {
              state.config.alwaysOnTop = e.target.checked;
              ipcSend("set_config", { key: "alwaysOnTop", value: e.target.checked });
            });
            panel.querySelector("#pref-open-cfg-dir")?.addEventListener("click", () => {
              ipcSend("open_config_dir");
            });
          },
        },
        {
          id: "performance",
          label: "Performance",
          html: `
            <h3 class="prefs-section-title">Runtime</h3>
            <div class="prefs-row">
              <label class="pop-check"><input id="pref-show-ram" type="checkbox"${state.config.showMemoryMetrics ? " checked" : ""}><span>Show RAM usage in status bar (opt-in)</span></label>
              <label class="pop-check"><input id="pref-gpu-accel" type="checkbox"${state.config.gpuAcceleration ? " checked" : ""}><span>Enable GPU acceleration (applies on restart)</span></label>
            </div>
          `,
          onMount: (panel) => {
            panel.querySelector("#pref-show-ram")?.addEventListener("change", (e) => {
              state.config.showMemoryMetrics = e.target.checked;
              ipcSend("set_config", { key: "showMemoryMetrics", value: e.target.checked });
            });
            panel.querySelector("#pref-gpu-accel")?.addEventListener("change", (e) => {
              state.config.gpuAcceleration = e.target.checked;
              ipcSend("set_config", { key: "gpuAcceleration", value: e.target.checked });
            });
          },
        },
        {
          id: "desktop",
          label: "Desktop",
          html: `
            <h3 class="prefs-section-title">File Associations</h3>
            <div class="prefs-row">
              <div class="prefs-desc">Register CaelCSV for <code>.csv</code> and <code>.tsv</code> files (per-user).</div>
              <div class="prefs-actions-row">
                <button class="about-btn about-btn-primary" id="pref-reg-assoc" type="button">${state.isRegistered ? "Re-register" : "Register"} Associations</button>
                <button class="about-btn" id="pref-unreg-assoc" type="button">Unregister</button>
                <button class="about-btn" id="pref-default-apps" type="button">Default Apps Settings</button>
              </div>
            </div>
          `,
          onMount: (panel) => {
            panel.querySelector("#pref-reg-assoc")?.addEventListener("click", () => {
              ipcSend("register_assoc", { register: true });
            });
            panel.querySelector("#pref-unreg-assoc")?.addEventListener("click", () => {
              ipcSend("register_assoc", { register: false });
            });
            panel.querySelector("#pref-default-apps")?.addEventListener("click", () => {
              ipcSend("open_default_apps");
            });
          },
        },
      ],
    });
  }

  function openAbout() {
    CaelUI.openAboutModal({
      name: BOOT.appName || "CaelCSV",
      version: BOOT.version || "0.1.0",
      description: BOOT.description || "Fast offline CSV & TSV table viewer and analyzer.",
      credits: "MIT License. Zero telemetry — 100% offline unless you check for updates.",
      repoUrl: BOOT.repoUrl || "",
      licenseUrl: BOOT.licenseUrl || "",
      iconUrl: BOOT.iconUrl || "/icon-128.png",
      onCheckUpdates: () => {
        ipcSend("check_updates");
      },
      onOpenUrl: (url) => {
        ipcSend("open_external", { url });
      },
    });
  }

  function openPalette() {
    const commands = [
      {
        mode: "commands",
        badge: "Cmd",
        title: "Open CSV / TSV File…",
        sub: "Ctrl+O",
        run: () => ipcSend("open_dialog"),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Reload Current File",
        sub: "Ctrl+R",
        run: () => triggerReload(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Toggle Filter Bar",
        sub: "Ctrl+F",
        run: () => toggleFilterBar(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Toggle Column Profile",
        sub: "Analyzer",
        run: () => toggleProfilePanel(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Export Filtered CSV (Formula-Safe)…",
        sub: "Safe export",
        run: () => {
          if (state.summary) {
            ipcSend("export_csv", {
              doc_version: state.docVersion,
              query_id: state.queryId,
            });
          }
        },
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Toggle Always on Top",
        sub: "Ctrl+Shift+P",
        run: () => ipcSend("toggle_always_on_top"),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Cycle Theme Mode (System / Light / Dark)",
        sub: "Ctrl+Shift+T",
        run: () => ipcSend("cycle_theme_mode"),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Preferences…",
        sub: "Ctrl+,",
        run: () => openPreferences(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "About CaelCSV",
        sub: `v${BOOT.version || "0.1.0"}`,
        run: () => openAbout(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: BOOT.isWindows === false ? "Reveal File in File Manager" : "Reveal File in Explorer",
        sub: "Current file",
        run: () => revealCurrentFile(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Clear Recent Files",
        sub: "History",
        run: () => ipcSend("clear_recent_files"),
      },
    ];

    state.themes.forEach((t) => {
      commands.push({
        mode: "themes",
        badge: "Theme",
        title: t.name,
        sub: t.id === state.config.colorTheme ? "Active" : "",
        run: () => {
          state.config.colorTheme = t.id;
          ipcSend("set_config", { key: "colorTheme", value: t.id });
        },
      });
    });

    CaelUI.openCommandPalette({
      placeholder: "Type a command or @theme…",
      hints: [
        { prefix: ">", label: "commands" },
        { prefix: "@", label: "themes" },
      ],
      getItems: () => commands,
    });
  }

  function onHostEvent(name, payload) {
    const p = payload || {};
    switch (name) {
      case "load_started": {
        setBusy(true, `Indexing ${p.display_name || "file"}…`);
        break;
      }
      case "busy": {
        setBusy(Boolean(p.busy), p.label);
        if (!p.busy) {
          state.inFlightStart = -1;
          state.inFlightEnd = -1;
        }
        break;
      }
      case "doc_loaded": {
        if (typeof p.doc_version === "number" && p.doc_version < state.docVersion) {
          return;
        }
        setBusy(false);
        state.docVersion = p.doc_version;
        state.queryId = p.query_id || 0;
        state.delimiterOverride =
          typeof p.delimiter_override === "string" ? p.delimiter_override : "auto";
        state.summary = p.summary;
        state.totalView = p.summary ? p.summary.data_row_count || 0 : 0;
        state.sortCol = null;
        state.sortDesc = false;
        state.cache.clear();
        state.inFlightStart = -1;
        state.inFlightEnd = -1;
        state.selectedRow = -1;
        state.selectedCol = -1;
        state.profileLoadedForDoc = -1;

        el("empty-state")?.classList.add("hidden");
        el("table-shell")?.classList.remove("hidden");
        el("cell-inspector")?.classList.remove("hidden");
        renderToolbar();

        const vp = el("table-viewport");
        if (vp) vp.scrollTop = 0;

        populateFilterColumns();
        renderTableHeader();
        updateStatusBar();
        updateCellInspector();
        renderVisibleRows();

        if (state.profileOpen) {
          state.profileId += 1;
          ipcSend("request_profile", {
            doc_version: state.docVersion,
            profile_id: state.profileId,
          });
        }
        break;
      }
      case "query_ready": {
        if (p.doc_version !== state.docVersion || p.query_id !== state.queryId) {
          return;
        }
        setBusy(false);
        state.totalView = p.filtered_count || 0;
        state.cache.clear();
        state.inFlightStart = -1;
        state.inFlightEnd = -1;
        state.selectedRow = -1;
        state.selectedCol = -1;
        const vp = el("table-viewport");
        if (vp) vp.scrollTop = 0;
        updateStatusBar();
        updateCellInspector();
        renderTableHeader();
        renderVisibleRows();
        break;
      }
      case "rows_slice": {
        if (p.doc_version !== state.docVersion || p.query_id !== state.queryId) {
          return;
        }
        const start = Number(p.start) || 0;
        const rows = Array.isArray(p.rows) ? p.rows : [];
        const nums = Array.isArray(p.row_nums) ? p.row_nums : [];
        for (let i = 0; i < rows.length; i++) {
          state.cache.set(start + i, {
            num: nums[i] !== undefined ? nums[i] : start + i + 1,
            cells: rows[i],
          });
        }
        if (state.cache.size > 4000) {
          state.cache.clear();
          for (let i = 0; i < rows.length; i++) {
            state.cache.set(start + i, {
              num: nums[i] !== undefined ? nums[i] : start + i + 1,
              cells: rows[i],
            });
          }
        }
        state.inFlightStart = -1;
        state.inFlightEnd = -1;
        renderVisibleRows();
        if (state.selectedRow >= start && state.selectedRow < start + rows.length) {
          updateCellInspector();
        }
        break;
      }
      case "profile_ready": {
        if (p.doc_version !== state.docVersion || p.profile_id !== state.profileId) {
          return;
        }
        state.profileLoadedForDoc = state.docVersion;
        renderProfile(p.profile);
        break;
      }
      case "clipboard_write": {
        copyToClipboard(String(p.text ?? ""), p.toast || "Copied.");
        break;
      }
      case "config_changed": {
        const prevMetrics = Boolean(state.config.showMemoryMetrics);
        state.config = Object.assign(state.config, p);
        if (Array.isArray(p.themes)) state.themes = p.themes;
        if (typeof p.isRegistered === "boolean") state.isRegistered = p.isRegistered;
        applyConfigVisuals(state.config);
        renderToolbar();
        if (state.summary) renderVisibleRows();
        if (Boolean(state.config.showMemoryMetrics) !== prevMetrics) {
          syncMemoryPolling();
        }
        updateStatusBar();
        break;
      }
      case "recent_files": {
        if (Array.isArray(p.files)) {
          state.recentFiles = p.files;
          renderRecentFiles();
        }
        break;
      }
      case "memory_metrics": {
        if (state.config.showMemoryMetrics) {
          state.lastMetricsText = `RAM ${formatBytes(p.total_bytes || 0)}`;
          const ramEl = el("sb-metrics");
          if (ramEl) {
            ramEl.textContent = state.lastMetricsText;
          } else {
            updateStatusBar();
          }
        }
        break;
      }
      case "update_result": {
        CaelUI.setUpdateResult(p);
        break;
      }
      case "app_dialog": {
        CaelUI.openAppDialog(p);
        break;
      }
      case "notice": {
        CaelUI.openAppDialog({
          id: 0,
          level: p.level || "info",
          title: p.title || "Notice",
          message: p.message || "",
          detail: p.detail || "",
        });
        break;
      }
      case "toast": {
        CaelUI.showToast(p.message || "");
        break;
      }
    }
  }

  function wireUi() {
    el("btn-empty-open")?.addEventListener("click", () => ipcSend("open_dialog"));
    el("btn-filter-close")?.addEventListener("click", () => toggleFilterBar(false));
    el("btn-filter-clear")?.addEventListener("click", () => {
      const inp = el("find-input");
      if (inp) inp.value = "";
      state.filterText = "";
      runQuery();
    });
    el("btn-profile-close")?.addEventListener("click", () => toggleProfilePanel(false));

    const scheduleFilter = () => {
      if (state.filterTimer) clearTimeout(state.filterTimer);
      state.filterTimer = setTimeout(() => {
        state.filterTimer = 0;
        const inp = el("find-input");
        state.filterText = inp ? inp.value : "";
        runQuery();
      }, FILTER_DEBOUNCE_MS);
    };

    el("find-input")?.addEventListener("input", scheduleFilter);
    el("filter-col")?.addEventListener("change", (e) => {
      state.filterCol = e.target.value === "all" ? null : Number(e.target.value);
      runQuery();
    });
    el("filter-case")?.addEventListener("change", (e) => {
      state.caseSensitive = Boolean(e.target.checked);
      runQuery();
    });

    el("btn-copy-cell-safe")?.addEventListener("click", () => {
      if (state.selectedRow < 0 || state.selectedCol < 0) return;
      ipcSend("copy_cell", {
        doc_version: state.docVersion,
        query_id: state.queryId,
        view_row: state.selectedRow,
        col: state.selectedCol,
        safe: true,
      });
    });
    el("btn-copy-cell-raw")?.addEventListener("click", () => {
      if (state.selectedRow < 0 || state.selectedCol < 0) return;
      ipcSend("copy_cell", {
        doc_version: state.docVersion,
        query_id: state.queryId,
        view_row: state.selectedRow,
        col: state.selectedCol,
        safe: false,
      });
    });
    el("btn-copy-row-safe")?.addEventListener("click", () => {
      if (state.selectedRow < 0) return;
      ipcSend("copy_row", {
        doc_version: state.docVersion,
        query_id: state.queryId,
        view_row: state.selectedRow,
        safe: true,
      });
    });

    // rAF-throttled virtualized scrolling + scrollend (with 100ms WebKitGTK 4.1 fallback)
    const viewport = el("table-viewport");
    if (viewport) {
      const onScrollFrame = () => {
        state.scrollRaf = 0;
        renderVisibleRows();
      };
      viewport.addEventListener(
        "scroll",
        () => {
          if (!state.scrollRaf) {
            state.scrollRaf = requestAnimationFrame(onScrollFrame);
          }
          if (!("onscrollend" in window)) {
            if (state.scrollEndTimer) clearTimeout(state.scrollEndTimer);
            state.scrollEndTimer = setTimeout(() => {
              state.scrollEndTimer = 0;
              renderVisibleRows();
            }, 100);
          }
        },
        { passive: true },
      );
      if ("onscrollend" in window) {
        viewport.addEventListener("scrollend", () => {
          renderVisibleRows();
        });
      }
    }

    window.addEventListener("resize", () => {
      if (state.summary) renderVisibleRows();
    });

    CaelUI.wireGlobalShortcuts({
      onOpen: () => ipcSend("open_dialog"),
      onReload: () => triggerReload(),
      onFind: () => toggleFilterBar(true),
      onCommandPalette: () => openPalette(),
      onPreferences: () => openPreferences(),
      onCycleTheme: () => ipcSend("cycle_theme_mode"),
      onAlwaysOnTop: () => ipcSend("toggle_always_on_top"),
      onFullscreen: () => ipcSend("toggle_fullscreen"),
      onZoomIn: () => adjustZoom(10),
      onZoomOut: () => adjustZoom(-10),
      onZoomReset: () => setZoomPercent(100),
      onEscape: () => {
        if (CaelUI.getActivePopover()) {
          CaelUI.closeMenuPopover(true);
          return true;
        }
        const bar = el("find-bar");
        if (bar && !bar.classList.contains("hidden")) {
          toggleFilterBar(false);
          return true;
        }
        return false;
      },
    });
  }

  window.__CAEL_CSV_ON__ = onHostEvent;
  applyConfigVisuals(state.config);
  renderToolbar();
  updateStatusBar();
  renderRecentFiles();
  wireUi();
  syncMemoryPolling();

  if (BOOT.initialError) {
    CaelUI.openAppDialog({
      id: 0,
      level: "error",
      title: "Unable to Open File",
      message: String(BOOT.initialError),
    });
  }

  ipcSend("ready");
})();
