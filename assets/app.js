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
  const PROFILE_DEBOUNCE_MS = 250;
  const MAX_CELL_EDIT_BYTES = 200 * 1024;
  const MAX_PASTE_IPC_BYTES = 900 * 1024;
  const DEFAULT_COL_WIDTH = 168;
  const MIN_COL_WIDTH = 56;
  const MAX_COL_WIDTH = 720;
  const textEncoder = new TextEncoder();
  let measureCtx = null;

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
    replaceOpen: false,
    wholeCell: false,
    editable: false,
    readOnlyReason: "",
    isUntitled: false,
    dirty: false,
    canUndo: false,
    canRedo: false,
    externalConflict: false,
    externalMissing: false,
    readOnlyReloadAvailable: false,
    editingCell: null, // { viewRow, col, originalValue, inputEl, committing }
    pendingFocusCell: null, // { viewRow, col, scrollIntoView }
    inspectorOriginalVal: "",
    colWidths: [],
    rightAlignedCols: new Set(),
    userAlignedCols: new Set(),
    resizingCol: null,
    cache: new Map(), // view_row -> { num, cells }
    inFlightStart: -1,
    inFlightEnd: -1,
    selectedRow: -1,
    selectedCol: -1,
    anchorRow: -1,
    anchorCol: -1,
    draggingSelection: false,
    profileOpen: false,
    profileLoadedForDoc: -1,
    profileStale: false,
    profileTimer: 0,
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

  function getSelectionBounds() {
    if (state.selectedRow < 0 || state.selectedCol < 0) return null;
    const ar = state.anchorRow >= 0 ? state.anchorRow : state.selectedRow;
    const ac = state.anchorCol >= 0 ? state.anchorCol : state.selectedCol;
    return {
      r0: Math.min(ar, state.selectedRow),
      r1: Math.max(ar, state.selectedRow),
      c0: Math.min(ac, state.selectedCol),
      c1: Math.max(ac, state.selectedCol),
    };
  }

  function isMultiCellSelection() {
    const b = getSelectionBounds();
    return Boolean(b && (b.r1 > b.r0 || b.c1 > b.c0));
  }

  function updateSelectionClassesInDom() {
    const bounds = getSelectionBounds();
    const cells = document.querySelectorAll(".csv-table tbody td[data-col]");
    cells.forEach((td) => {
      const tr = td.parentElement;
      const r = Number(tr?.getAttribute("data-view-row"));
      const c = Number(td.getAttribute("data-col"));
      const isActive = r === state.selectedRow && c === state.selectedCol;
      const inRange = Boolean(
        bounds && r >= bounds.r0 && r <= bounds.r1 && c >= bounds.c0 && c <= bounds.c1,
      );
      td.classList.toggle("cell-selected", isActive);
      td.classList.toggle("cell-in-range", inRange && !isActive);
      td.tabIndex = isActive ? 0 : -1;
    });
  }

  function ensureColWidthsLength(colCount) {
    while (state.colWidths.length < colCount) {
      state.colWidths.push(DEFAULT_COL_WIDTH);
    }
    if (state.colWidths.length > colCount) {
      state.colWidths.length = colCount;
    }
  }

  function renderColGroup() {
    const cg = el("table-colgroup");
    if (!cg || !state.summary) return;
    const colCount = Math.max(1, state.summary.col_count || 1);
    ensureColWidthsLength(colCount);
    cg.textContent = "";

    const rnCol = document.createElement("col");
    rnCol.className = "col-rownum-col";
    cg.appendChild(rnCol);

    for (let c = 0; c < colCount; c++) {
      const col = document.createElement("col");
      col.style.width = `${state.colWidths[c]}px`;
      cg.appendChild(col);
    }
  }

  function setColumnWidth(colIdx, px) {
    if (!state.summary) return;
    const clamped = Math.max(MIN_COL_WIDTH, Math.min(MAX_COL_WIDTH, Math.round(px)));
    state.colWidths[colIdx] = clamped;
    const cg = el("table-colgroup");
    const colEl = cg?.children?.[colIdx + 1];
    if (colEl instanceof HTMLElement) {
      colEl.style.width = `${clamped}px`;
    }
  }

  function autoFitColumn(colIdx) {
    if (!state.summary) return;
    if (!measureCtx) {
      const canvas = document.createElement("canvas");
      measureCtx = canvas.getContext("2d");
    }
    const headers = state.summary.display_headers || state.summary.headers || [];
    const tableEl = el("data-table");
    const font = tableEl ? getComputedStyle(tableEl).font : "12.5px system-ui, sans-serif";
    if (measureCtx) measureCtx.font = font;

    const measure = (txt) => {
      const s = String(txt ?? "");
      if (!measureCtx) return s.length * 8;
      return measureCtx.measureText(s).width;
    };

    let maxW = measure(headers[colIdx] || `Column ${colIdx + 1}`) + 30;
    let sampled = 0;
    for (const entry of state.cache.values()) {
      if (sampled >= 200) break;
      const val = entry && Array.isArray(entry.cells) ? entry.cells[colIdx] : "";
      const w = measure(val) + 22;
      if (w > maxW) maxW = w;
      sampled += 1;
    }
    setColumnWidth(colIdx, Math.max(72, Math.min(480, maxW)));
  }

  function resetAllColumnWidths() {
    if (!state.summary) return;
    const colCount = Math.max(1, state.summary.col_count || 1);
    state.colWidths = new Array(colCount).fill(DEFAULT_COL_WIDTH);
    renderColGroup();
  }

  function syncReplaceButtons() {
    const canReplace = Boolean(state.summary) && state.editable;
    const bOne = el("btn-replace-one");
    const bAll = el("btn-replace-all");
    if (bOne) bOne.disabled = !canReplace;
    if (bAll) bAll.disabled = !canReplace;
  }

  function toggleReplaceBar(forceOpen) {
    const bar = el("find-bar");
    const row = el("replace-row");
    const toggleBtn = el("btn-replace-toggle");
    if (!bar || !row) return;
    const next = typeof forceOpen === "boolean" ? forceOpen : !state.replaceOpen;
    state.replaceOpen = next;
    if (next) {
      bar.classList.remove("hidden");
    }
    row.classList.toggle("hidden", !next);
    if (toggleBtn) {
      toggleBtn.setAttribute("aria-expanded", next ? "true" : "false");
      toggleBtn.classList.toggle("active", next);
    }
    syncReplaceButtons();
    renderToolbar();
    if (next) {
      const findInp = el("find-input");
      if (findInp && !findInp.value) {
        findInp.focus();
      } else {
        el("replace-input")?.focus();
        el("replace-input")?.select();
      }
    }
  }

  function triggerFindMatch(backwards) {
    if (!state.summary) return;
    const needle = el("find-input")?.value || "";
    if (!needle) return;
    ipcSend("find_match", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      needle,
      column: state.filterCol,
      case_sensitive: state.caseSensitive,
      whole_cell: state.wholeCell,
      from_view_row: state.selectedRow >= 0 ? state.selectedRow : null,
      from_col: state.selectedCol >= 0 ? state.selectedCol : null,
      backwards: Boolean(backwards),
    });
  }

  function triggerReplaceOne() {
    if (!state.summary || !state.editable) return;
    const needle = el("find-input")?.value || "";
    if (!needle) return;
    commitActiveEdit("none");
    commitInspectorIfDirty();
    ipcSend("replace_current", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      view_row: Math.max(state.selectedRow, 0),
      col: Math.max(state.selectedCol, 0),
      needle,
      replacement: el("replace-input")?.value || "",
      column: state.filterCol,
      case_sensitive: state.caseSensitive,
      whole_cell: state.wholeCell,
    });
  }

  function triggerReplaceAll() {
    if (!state.summary || !state.editable) return;
    const needle = el("find-input")?.value || "";
    if (!needle) return;
    commitActiveEdit("none");
    commitInspectorIfDirty();
    ipcSend("replace_all", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      needle,
      replacement: el("replace-input")?.value || "",
      column: state.filterCol,
      case_sensitive: state.caseSensitive,
      whole_cell: state.wholeCell,
    });
  }

  function triggerCopyRange(safe, format) {
    const b = getSelectionBounds();
    if (!state.summary || !b) return;
    ipcSend("copy_range", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      r0: b.r0,
      r1: b.r1,
      c0: b.c0,
      c1: b.c1,
      safe: Boolean(safe),
      format: format || "tsv",
    });
  }

  function triggerClearRange() {
    const b = getSelectionBounds();
    if (!state.summary || !state.editable || !b) return;
    commitActiveEdit("none");
    ipcSend("clear_range", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      r0: b.r0,
      r1: b.r1,
      c0: b.c0,
      c1: b.c1,
    });
  }

  const FORMULA_TRIGGER_RE = /^[=+\-@\uFF1D\uFF0B\uFF0D\uFF20]/;

  function isLeadingFormulaSkipChar(ch) {
    const code = ch.charCodeAt(0);
    return (
      code <= 0x20 ||
      (code >= 0x7f && code <= 0x9f) ||
      code === 0xfeff ||
      code === 0x200b ||
      /\s/.test(ch)
    );
  }

  function isFormulaInjectionRisk(raw) {
    const s = String(raw ?? "");
    if (!s) return false;
    if (s[0] === "\t" || s[0] === "\r" || s[0] === "\n" || FORMULA_TRIGGER_RE.test(s)) {
      return true;
    }
    let idx = 0;
    while (idx < s.length && isLeadingFormulaSkipChar(s[idx])) {
      idx += 1;
    }
    return idx < s.length && FORMULA_TRIGGER_RE.test(s[idx]);
  }

  function utf8ByteLength(str) {
    return textEncoder.encode(String(str ?? "")).length;
  }

  function syncSummaryFlags(sum) {
    if (!sum) {
      state.editable = false;
      state.readOnlyReason = "";
      state.isUntitled = false;
      state.dirty = false;
      state.canUndo = false;
      state.canRedo = false;
      return;
    }
    state.editable = Boolean(sum.editable);
    state.readOnlyReason = String(sum.read_only_reason || "");
    state.isUntitled = Boolean(sum.is_untitled);
    state.dirty = Boolean(sum.dirty);
    state.canUndo = Boolean(sum.can_undo);
    state.canRedo = Boolean(sum.can_redo);
  }

  function markProfileStale() {
    state.profileStale = true;
    state.profileLoadedForDoc = -1;
    if (!state.profileOpen || !state.summary) return;
    if (state.profileTimer) clearTimeout(state.profileTimer);
    state.profileTimer = setTimeout(() => {
      state.profileTimer = 0;
      if (!state.profileOpen || !state.summary) return;
      state.profileId += 1;
      ipcSend("request_profile", {
        doc_version: state.docVersion,
        profile_id: state.profileId,
      });
    }, PROFILE_DEBOUNCE_MS);
  }

  function commitInspectorIfDirty() {
    const inspEl = el("inspector-value");
    if (
      !inspEl ||
      !state.summary ||
      !state.editable ||
      state.selectedRow < 0 ||
      state.selectedCol < 0
    ) {
      return;
    }
    const nextVal = inspEl.value;
    if (nextVal === state.inspectorOriginalVal) return;
    if (utf8ByteLength(nextVal) > MAX_CELL_EDIT_BYTES) {
      inspEl.value = state.inspectorOriginalVal;
      CaelUI.showToast("Cell value exceeds maximum editable size (200 KB).");
      return;
    }
    state.inspectorOriginalVal = nextVal;
    ipcSend("edit_cell", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      view_row: state.selectedRow,
      col: state.selectedCol,
      value: nextVal,
      move_dir: "none",
    });
  }

  function triggerSave(saveAs) {
    if (!state.summary || !state.editable) return;
    commitActiveEdit("none");
    commitInspectorIfDirty();
    ipcSend(saveAs ? "save_as" : "save", { doc_version: state.docVersion });
  }

  function triggerNewUntitled() {
    commitActiveEdit("none");
    commitInspectorIfDirty();
    ipcSend("new_untitled");
  }

  function triggerUndo() {
    if (!state.summary || !state.canUndo) return;
    commitActiveEdit("none");
    commitInspectorIfDirty();
    ipcSend("undo", { doc_version: state.docVersion });
  }

  function triggerRedo() {
    if (!state.summary || !state.canRedo) return;
    commitActiveEdit("none");
    commitInspectorIfDirty();
    ipcSend("redo", { doc_version: state.docVersion });
  }

  function triggerInsertRow(position, viewRowOverride) {
    if (!state.summary || !state.editable) return;
    commitActiveEdit("none");
    const vr =
      typeof viewRowOverride === "number"
        ? viewRowOverride
        : state.selectedRow >= 0
          ? state.selectedRow
          : null;
    ipcSend("insert_row", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      view_row: vr,
      position: position === "above" ? "above" : "below",
    });
  }

  function triggerDeleteRow(viewRowOverride) {
    if (!state.summary || !state.editable) return;
    const vr = typeof viewRowOverride === "number" ? viewRowOverride : state.selectedRow;
    if (vr < 0) return;
    commitActiveEdit("none");
    ipcSend("delete_row", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      view_row: vr,
    });
  }

  function triggerInsertColumn(position, colOverride) {
    if (!state.summary || !state.editable) return;
    const c = typeof colOverride === "number" ? colOverride : state.selectedCol;
    if (c < 0) return;
    commitActiveEdit("none");
    ipcSend("insert_column", {
      doc_version: state.docVersion,
      col: c,
      position: position === "left" ? "left" : "right",
      name: null,
    });
  }

  function triggerDeleteColumn(colOverride) {
    if (!state.summary || !state.editable) return;
    const c = typeof colOverride === "number" ? colOverride : state.selectedCol;
    if (c < 0) return;
    commitActiveEdit("none");
    ipcSend("delete_column", {
      doc_version: state.docVersion,
      col: c,
    });
  }

  function openRenameColumnModal(colOverride) {
    if (!state.summary || !state.editable || !state.summary.has_header) return;
    const c = typeof colOverride === "number" ? colOverride : state.selectedCol;
    if (c < 0) return;
    commitActiveEdit("none");
    const headers = state.summary.headers || [];
    const curName = String(headers[c] ?? `Column ${c + 1}`);

    let modal = document.getElementById("rename-col-modal");
    if (!modal) {
      modal = document.createElement("div");
      modal.id = "rename-col-modal";
      modal.className = "cael-modal-backdrop hidden";
      modal.setAttribute("role", "dialog");
      modal.setAttribute("aria-modal", "true");
      modal.setAttribute("aria-labelledby", "rename-col-title");
      (document.getElementById("app-root") || document.body).appendChild(modal);
    }

    modal.textContent = "";
    const card = document.createElement("div");
    card.className = "cael-modal-card";

    const header = document.createElement("div");
    header.className = "app-dialog-header";
    const title = document.createElement("h2");
    title.id = "rename-col-title";
    title.textContent = `Rename Column ${c + 1}`;
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "tb-btn";
    closeBtn.setAttribute("aria-label", "Close rename dialog");
    closeBtn.textContent = "✕";
    header.appendChild(title);
    header.appendChild(closeBtn);

    const form = document.createElement("form");
    form.className = "rename-col-form";
    const label = document.createElement("label");
    label.className = "rename-col-label";
    label.setAttribute("for", "rename-col-input");
    label.textContent = "Column header name";
    const input = document.createElement("input");
    input.id = "rename-col-input";
    input.type = "text";
    input.className = "rename-col-input";
    input.value = curName;
    input.autocomplete = "off";
    input.spellcheck = false;

    const actions = document.createElement("div");
    actions.className = "app-dialog-actions";
    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "about-btn";
    cancelBtn.textContent = "Cancel";
    const saveBtn = document.createElement("button");
    saveBtn.type = "submit";
    saveBtn.className = "about-btn about-btn-primary";
    saveBtn.textContent = "Rename";
    actions.appendChild(saveBtn);
    actions.appendChild(cancelBtn);

    form.appendChild(label);
    form.appendChild(input);
    form.appendChild(actions);

    card.appendChild(header);
    card.appendChild(form);
    modal.appendChild(card);

    const close = () => {
      modal.classList.add("hidden");
      modal.textContent = "";
      CaelUI.deactivateModal(modal, true);
    };

    closeBtn.addEventListener("click", close);
    cancelBtn.addEventListener("click", close);
    modal.onclick = (e) => {
      if (e.target === modal) close();
    };
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      const next = input.value;
      if (utf8ByteLength(next) > MAX_CELL_EDIT_BYTES) {
        CaelUI.showToast("Column name exceeds maximum editable size (200 KB).");
        return;
      }
      close();
      if (next !== curName) {
        ipcSend("rename_column", {
          doc_version: state.docVersion,
          col: c,
          name: next,
        });
      }
    });

    modal.classList.remove("hidden");
    CaelUI.activateModal(modal, "#rename-col-input", { onEscape: close });
    requestAnimationFrame(() => input.select());
  }

  function showDiagnosticBanner(text) {
    const banner = el("diagnostic-banner");
    const msg = el("diagnostic-banner-text");
    if (!banner || !msg) return;
    const s = String(text || "");
    msg.textContent = s;
    msg.title = s;
    banner.classList.remove("hidden");
  }

  function hideDiagnosticBanner() {
    const banner = el("diagnostic-banner");
    if (banner) banner.classList.add("hidden");
  }

  function renderConflictBanner() {
    const banner = el("conflict-banner");
    if (!banner) return;
    banner.textContent = "";
    if (!state.externalConflict || !state.summary) {
      banner.classList.add("hidden");
      return;
    }

    const msg = document.createElement("span");
    msg.className = "conflict-text";
    const actions = document.createElement("div");
    actions.className = "conflict-actions";

    if (state.externalMissing) {
      msg.textContent = "This file was deleted or moved on disk.";
      const saveAsBtn = document.createElement("button");
      saveAsBtn.type = "button";
      saveAsBtn.className = "tb-btn conflict-btn-reload";
      saveAsBtn.textContent = "Save As…";
      saveAsBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "save_as",
        });
      });
      const keepBtn = document.createElement("button");
      keepBtn.type = "button";
      keepBtn.className = "tb-btn";
      keepBtn.textContent = "Keep My Edits";
      keepBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "keep",
        });
      });
      actions.appendChild(saveAsBtn);
      actions.appendChild(keepBtn);
    } else if (state.readOnlyReloadAvailable) {
      msg.textContent = "This file changed on disk. Reload to view the latest contents.";
      const reloadBtn = document.createElement("button");
      reloadBtn.type = "button";
      reloadBtn.className = "tb-btn conflict-btn-reload";
      reloadBtn.textContent = "Reload from Disk";
      reloadBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "reload",
        });
      });
      const dismissBtn = document.createElement("button");
      dismissBtn.type = "button";
      dismissBtn.className = "tb-btn";
      dismissBtn.textContent = "Dismiss";
      dismissBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "keep",
        });
      });
      actions.appendChild(reloadBtn);
      actions.appendChild(dismissBtn);
    } else {
      msg.textContent = "This file changed on disk while you have unsaved edits.";
      const reloadBtn = document.createElement("button");
      reloadBtn.type = "button";
      reloadBtn.className = "tb-btn conflict-btn-reload";
      reloadBtn.textContent = "Reload from Disk";
      reloadBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "reload",
        });
      });
      const keepBtn = document.createElement("button");
      keepBtn.type = "button";
      keepBtn.className = "tb-btn";
      keepBtn.textContent = "Keep My Edits";
      keepBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "keep",
        });
      });
      actions.appendChild(reloadBtn);
      actions.appendChild(keepBtn);
    }

    banner.appendChild(msg);
    banner.appendChild(actions);
    banner.classList.remove("hidden");
  }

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
    const canSave = hasDoc && state.editable && (state.dirty || state.isUntitled);
    const revealLabel = BOOT.isWindows === false ? "Reveal in File Manager" : "Reveal in Explorer";
    const items = [
      {
        label: "New Empty CSV",
        shortcut: "Ctrl+N",
        shortcutAria: "Control+N",
        onClick: () => triggerNewUntitled(),
      },
      {
        label: "Open File…",
        shortcut: "Ctrl+O",
        shortcutAria: "Control+O",
        onClick: () => {
          commitActiveEdit("none");
          ipcSend("open_dialog");
        },
      },
      {
        label: "Save",
        shortcut: "Ctrl+S",
        shortcutAria: "Control+S",
        disabled: !canSave,
        onClick: () => triggerSave(false),
      },
      {
        label: "Save As…",
        shortcut: "Ctrl+Shift+S",
        shortcutAria: "Control+Shift+S",
        disabled: !hasDoc || !state.editable,
        onClick: () => triggerSave(true),
      },
      {
        label: "Reload",
        shortcut: "Ctrl+R",
        shortcutAria: "Control+R",
        disabled: !hasDoc || state.isUntitled,
        onClick: () => triggerReload(),
      },
      {
        label: "Export Filtered CSV…",
        disabled: !hasDoc,
        onClick: () => {
          if (state.summary) {
            commitActiveEdit("none");
            ipcSend("export_csv", {
              doc_version: state.docVersion,
              query_id: state.queryId,
            });
          }
        },
      },
      {
        label: revealLabel,
        disabled: !hasDoc || state.isUntitled,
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
          onClick: () => {
            commitActiveEdit("none");
            ipcSend("open_path", { path: String(item.path || "") });
          },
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
        onClick: () => {
          commitActiveEdit("none");
          ipcSend("close_window");
        },
      },
    );
    return items;
  }

  function buildEditMenuItems() {
    const hasDoc = Boolean(state.summary);
    const hasRow = hasDoc && state.selectedRow >= 0;
    const hasCell = hasRow && state.selectedCol >= 0;
    const canEdit = hasDoc && state.editable;
    const canRename = canEdit && Boolean(state.summary?.has_header) && state.selectedCol >= 0;
    const canDelCol = canEdit && (state.summary?.col_count || 0) > 1 && state.selectedCol >= 0;
    return [
      {
        label: "Undo",
        shortcut: "Ctrl+Z",
        shortcutAria: "Control+Z",
        disabled: !state.canUndo,
        onClick: () => triggerUndo(),
      },
      {
        label: "Redo",
        shortcut: "Ctrl+Y",
        shortcutAria: "Control+Y",
        disabled: !state.canRedo,
        onClick: () => triggerRedo(),
      },
      { type: "divider" },
      {
        label: "Edit Cell",
        shortcut: "F2",
        shortcutAria: "F2",
        disabled: !canEdit || !hasCell,
        onClick: () => startCellEdit(state.selectedRow, state.selectedCol),
      },
      {
        label: "Insert Row Above",
        disabled: !canEdit,
        onClick: () => triggerInsertRow("above"),
      },
      {
        label: "Insert Row Below",
        disabled: !canEdit,
        onClick: () => triggerInsertRow("below"),
      },
      {
        label: "Delete Row",
        disabled: !canEdit || !hasRow,
        onClick: () => triggerDeleteRow(),
      },
      { type: "divider" },
      {
        label: "Insert Column Left",
        disabled: !canEdit || state.selectedCol < 0,
        onClick: () => triggerInsertColumn("left"),
      },
      {
        label: "Insert Column Right",
        disabled: !canEdit || state.selectedCol < 0,
        onClick: () => triggerInsertColumn("right"),
      },
      {
        label: "Rename Column…",
        disabled: !canRename,
        onClick: () => openRenameColumnModal(),
      },
      {
        label: "Delete Column",
        disabled: !canDelCol,
        onClick: () => triggerDeleteColumn(),
      },
      { type: "divider" },
      ...(isMultiCellSelection()
        ? [
            {
              label: "Copy Range (TSV Safe)",
              shortcut: "Ctrl+C",
              shortcutAria: "Control+C",
              onClick: () => triggerCopyRange(true, "tsv"),
            },
            {
              label: "Copy Range (TSV Raw)",
              onClick: () => triggerCopyRange(false, "tsv"),
            },
            {
              label: "Copy Range (CSV Safe)",
              onClick: () => triggerCopyRange(true, "csv"),
            },
            {
              label: "Clear Selected Cells",
              shortcut: "Delete",
              disabled: !canEdit,
              onClick: () => triggerClearRange(),
            },
          ]
        : [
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
          ]),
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
        disabled: !hasDoc || state.isUntitled,
        onClick: () => copyFilePath(),
      },
      { type: "divider" },
      {
        label: "Filter Table…",
        shortcut: "Ctrl+F",
        shortcutAria: "Control+F",
        onClick: () => toggleFilterBar(true),
      },
      {
        label: "Find & Replace…",
        shortcut: "Ctrl+H",
        shortcutAria: "Control+H",
        onClick: () => toggleReplaceBar(true),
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
          id: "btn-save",
          label: state.dirty ? "● Save" : "Save",
          extraClass: state.dirty ? "tb-save-dirty" : "",
          title: "Save (Ctrl+S)",
          ariaLabel: state.dirty ? "Save modified file" : "Save file",
          disabled: !hasDoc || !state.editable || (!state.dirty && !state.isUntitled),
          onClick: () => triggerSave(false),
        },
        {
          id: "btn-reload",
          icon: "reload",
          title: "Reload file (Ctrl+R / F5)",
          ariaLabel: "Reload file",
          disabled: !hasDoc || state.isUntitled,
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
    const leftItems = [];
    if (state.dirty) {
      leftItems.push({
        id: "sb-dirty",
        text: "● Modified",
        extraClass: "sb-dirty",
        sepBefore: showMetrics,
      });
    } else if (!state.editable) {
      leftItems.push({
        id: "sb-readonly",
        text: "Read-only",
        extraClass: "sb-readonly",
        title: state.readOnlyReason || "Opened in read-only fast mode",
        sepBefore: showMetrics,
      });
    }

    leftItems.push({
      id: "sb-encoding",
      text: diag.has_bom ? "UTF-8 BOM" : "UTF-8",
      sepBefore: showMetrics || leftItems.length > 0,
    });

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
    const tableEl = el("data-table");
    if (!thead || !state.summary) return;
    if (tableEl) {
      const colCount = Math.max(1, state.summary.col_count || 1);
      tableEl.setAttribute("aria-rowcount", String(state.totalView + 1));
      tableEl.setAttribute("aria-colcount", String(colCount + 1));
      tableEl.setAttribute("aria-readonly", state.editable ? "false" : "true");
    }
    if (caption) {
      caption.textContent = `${state.summary.display_name || "CSV table"} — ${formatNumber(state.totalView)} rows, ${formatNumber(state.summary.col_count || 0)} columns`;
    }

    thead.textContent = "";
    renderColGroup();
    const tr = document.createElement("tr");
    tr.setAttribute("role", "row");
    tr.setAttribute("aria-rowindex", "1");

    const rnTh = document.createElement("th");
    rnTh.scope = "col";
    rnTh.setAttribute("role", "columnheader");
    rnTh.setAttribute("aria-colindex", "1");
    rnTh.className = "col-rownum";
    rnTh.textContent = "#";
    tr.appendChild(rnTh);

    const headers = state.summary.display_headers || state.summary.headers || [];
    const colCount = state.summary.col_count || headers.length;
    for (let c = 0; c < colCount; c++) {
      const th = document.createElement("th");
      th.scope = "col";
      th.setAttribute("role", "columnheader");
      th.setAttribute("aria-colindex", String(c + 2));
      if (state.sortCol === c) {
        th.setAttribute("aria-sort", state.sortDesc ? "descending" : "ascending");
      }

      const btn = document.createElement("button");
      btn.type = "button";
      btn.id = `col-hdr-${c}`;
      btn.className = "csv-sort-btn";
      btn.setAttribute("aria-description", "Sortable");

      const labelText = String(headers[c] || `Column ${c + 1}`);
      const labelSpan = document.createElement("span");
      labelSpan.className = "csv-th-label";
      labelSpan.textContent = labelText;
      btn.title = `${labelText} (Alt+←/→ to resize)`;

      const glyph = document.createElement("span");
      glyph.className = "csv-sort-glyph";
      glyph.setAttribute("aria-hidden", "true");

      btn.appendChild(labelSpan);
      btn.appendChild(glyph);

      const colIdx = c;
      btn.addEventListener("click", () => {
        toggleSort(colIdx, labelText);
      });
      btn.addEventListener("keydown", (e) => {
        if (e.altKey && !e.ctrlKey && e.key === "ArrowRight") {
          e.preventDefault();
          setColumnWidth(colIdx, (state.colWidths[colIdx] || DEFAULT_COL_WIDTH) + 16);
        } else if (e.altKey && !e.ctrlKey && e.key === "ArrowLeft") {
          e.preventDefault();
          setColumnWidth(colIdx, (state.colWidths[colIdx] || DEFAULT_COL_WIDTH) - 16);
        } else if (e.altKey && !e.ctrlKey && e.key === "0") {
          e.preventDefault();
          setColumnWidth(colIdx, DEFAULT_COL_WIDTH);
        }
      });
      btn.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        openColumnContextMenu(colIdx, btn.id);
      });

      const resizer = document.createElement("span");
      resizer.className = "csv-col-resizer";
      resizer.setAttribute("role", "separator");
      resizer.setAttribute("aria-orientation", "vertical");
      resizer.setAttribute("aria-label", `Resize column ${labelText}`);
      resizer.addEventListener("click", (e) => e.stopPropagation());
      resizer.addEventListener("dblclick", (e) => {
        e.stopPropagation();
        autoFitColumn(colIdx);
      });
      resizer.addEventListener("pointerdown", (e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();
        const startX = e.clientX;
        const startWidth = state.colWidths[colIdx] || DEFAULT_COL_WIDTH;
        state.resizingCol = colIdx;
        resizer.classList.add("resizing");
        try {
          resizer.setPointerCapture(e.pointerId);
        } catch (_err) {}

        const onMove = (ev) => {
          setColumnWidth(colIdx, startWidth + (ev.clientX - startX));
        };
        const onUp = (ev) => {
          resizer.classList.remove("resizing");
          state.resizingCol = null;
          resizer.removeEventListener("pointermove", onMove);
          resizer.removeEventListener("pointerup", onUp);
          resizer.removeEventListener("pointercancel", onUp);
          try {
            resizer.releasePointerCapture(ev.pointerId);
          } catch (_err) {}
        };
        resizer.addEventListener("pointermove", onMove);
        resizer.addEventListener("pointerup", onUp);
        resizer.addEventListener("pointercancel", onUp);
      });

      th.appendChild(btn);
      th.appendChild(resizer);
      tr.appendChild(th);
    }

    thead.appendChild(tr);
  }

  function openColumnContextMenu(colIdx, anchorId) {
    if (!state.summary) return;
    const canEdit = state.editable;
    const canRename = canEdit && Boolean(state.summary.has_header);
    const canDel = canEdit && (state.summary.col_count || 0) > 1;
    const headers = state.summary.display_headers || state.summary.headers || [];
    const labelText = String(headers[colIdx] || `Column ${colIdx + 1}`);
    const isRightAligned = state.rightAlignedCols.has(colIdx);
    CaelUI.openMenuPopover({
      kind: `col_${colIdx}`,
      anchorId,
      ariaLabel: `Column ${labelText} menu`,
      focusFirst: true,
      items: [
        {
          label: "Sort / Toggle Sort",
          onClick: () => toggleSort(colIdx, labelText),
        },
        {
          label: "Auto-fit Column Width",
          onClick: () => autoFitColumn(colIdx),
        },
        {
          label: "Reset All Column Widths",
          onClick: () => resetAllColumnWidths(),
        },
        {
          label: "Align Right (Numeric)",
          role: "menuitemcheckbox",
          checked: isRightAligned,
          onClick: () => {
            state.userAlignedCols.add(colIdx);
            if (isRightAligned) {
              state.rightAlignedCols.delete(colIdx);
            } else {
              state.rightAlignedCols.add(colIdx);
            }
            renderVisibleRows();
          },
        },
        { type: "divider" },
        {
          label: "Insert Column Left",
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("left", colIdx),
        },
        {
          label: "Insert Column Right",
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("right", colIdx),
        },
        {
          label: "Rename Column…",
          disabled: !canRename,
          onClick: () => openRenameColumnModal(colIdx),
        },
        {
          label: "Delete Column",
          disabled: !canDel,
          onClick: () => triggerDeleteColumn(colIdx),
        },
      ],
    });
  }

  function openCellContextMenu(viewRow, colIdx, anchorId) {
    if (!state.summary) return;
    const canEdit = state.editable;
    const canDelCol = canEdit && (state.summary.col_count || 0) > 1;
    CaelUI.openMenuPopover({
      kind: `cell_${viewRow}_${colIdx}`,
      anchorId,
      ariaLabel: "Cell actions menu",
      focusFirst: true,
      items: [
        {
          label: "Edit Cell",
          shortcut: "F2",
          disabled: !canEdit,
          onClick: () => startCellEdit(viewRow, colIdx),
        },
        { type: "divider" },
        {
          label: "Insert Row Above",
          disabled: !canEdit,
          onClick: () => triggerInsertRow("above", viewRow),
        },
        {
          label: "Insert Row Below",
          disabled: !canEdit,
          onClick: () => triggerInsertRow("below", viewRow),
        },
        {
          label: "Delete Row",
          disabled: !canEdit,
          onClick: () => triggerDeleteRow(viewRow),
        },
        { type: "divider" },
        {
          label: "Insert Column Left",
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("left", colIdx),
        },
        {
          label: "Insert Column Right",
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("right", colIdx),
        },
        {
          label: "Delete Column",
          disabled: !canDelCol,
          onClick: () => triggerDeleteColumn(colIdx),
        },
        { type: "divider" },
        ...(isMultiCellSelection()
          ? [
              {
                label: "Copy Range (TSV Safe)",
                shortcut: "Ctrl+C",
                onClick: () => triggerCopyRange(true, "tsv"),
              },
              {
                label: "Copy Range (TSV Raw)",
                onClick: () => triggerCopyRange(false, "tsv"),
              },
              {
                label: "Copy Range (CSV Safe)",
                onClick: () => triggerCopyRange(true, "csv"),
              },
              {
                label: "Clear Selected Cells",
                shortcut: "Delete",
                disabled: !canEdit,
                onClick: () => triggerClearRange(),
              },
            ]
          : [
              {
                label: "Copy Cell (Safe)",
                onClick: () => {
                  ipcSend("copy_cell", {
                    doc_version: state.docVersion,
                    query_id: state.queryId,
                    view_row: viewRow,
                    col: colIdx,
                    safe: true,
                  });
                },
              },
              {
                label: "Copy Cell (Raw)",
                onClick: () => {
                  ipcSend("copy_cell", {
                    doc_version: state.docVersion,
                    query_id: state.queryId,
                    view_row: viewRow,
                    col: colIdx,
                    safe: false,
                  });
                },
              },
            ]),
        {
          label: "Copy Row (CSV Safe)",
          onClick: () => {
            ipcSend("copy_row", {
              doc_version: state.docVersion,
              query_id: state.queryId,
              view_row: viewRow,
              safe: true,
            });
          },
        },
      ],
    });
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
      CaelUI.announce(`Sorted by ${labelText}, ${state.sortDesc ? "descending" : "ascending"}`);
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

  function updateFormulaBadge(val) {
    const badge = el("inspector-formula-badge");
    if (!badge) return;
    if (isFormulaInjectionRisk(val)) {
      badge.textContent = "⚠ Formula trigger (neutralized on Safe Copy/Export)";
      badge.classList.remove("hidden");
    } else {
      badge.textContent = "";
      badge.classList.add("hidden");
    }
  }

  function updateCellInspector() {
    const coordEl = el("inspector-coord");
    const valEl = el("inspector-value");
    const btnSafe = el("btn-copy-cell-safe");
    const btnRaw = el("btn-copy-cell-raw");
    const btnRow = el("btn-copy-row-safe");

    if (!state.summary || state.selectedRow < 0 || state.selectedCol < 0) {
      if (coordEl) coordEl.textContent = "No cell selected";
      if (valEl) {
        valEl.value = "";
        valEl.readOnly = true;
      }
      state.inspectorOriginalVal = "";
      updateFormulaBadge("");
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

    const bounds = getSelectionBounds();
    let coordText = `Row ${formatNumber(rowNum)} · ${colName}`;
    if (bounds && (bounds.r1 > bounds.r0 || bounds.c1 > bounds.c0)) {
      const rSpan = bounds.r1 - bounds.r0 + 1;
      const cSpan = bounds.c1 - bounds.c0 + 1;
      coordText = `${formatNumber(rSpan)}×${formatNumber(cSpan)} cells · ${coordText}`;
    }
    if (coordEl) coordEl.textContent = coordText;
    state.inspectorOriginalVal = cellVal;
    if (valEl) {
      valEl.value = cellVal;
      valEl.readOnly = !state.editable || !rowEntry;
    }
    updateFormulaBadge(cellVal);
    if (btnSafe) btnSafe.disabled = false;
    if (btnRaw) btnRaw.disabled = false;
    if (btnRow) btnRow.disabled = false;
  }

  function moveFocusBy(deltaRow, deltaCol, extendSelection) {
    if (!state.summary || state.totalView === 0) return;
    const colCount = Math.max(1, state.summary.col_count || 1);
    const curRow = Math.max(state.selectedRow, 0);
    const curCol = Math.max(state.selectedCol, 0);
    const nextRow = Math.max(0, Math.min(state.totalView - 1, curRow + deltaRow));
    const nextCol = Math.max(0, Math.min(colCount - 1, curCol + deltaCol));
    focusCell(nextRow, nextCol, true, extendSelection);
  }

  function applyMoveDir(baseRow, baseCol, moveDir) {
    if (!moveDir || moveDir === "none") return;
    if (moveDir === "down") {
      state.selectedRow = baseRow;
      state.selectedCol = baseCol;
      moveFocusBy(1, 0);
    } else if (moveDir === "right") {
      state.selectedRow = baseRow;
      state.selectedCol = baseCol;
      moveFocusBy(0, 1);
    } else if (moveDir === "left") {
      state.selectedRow = baseRow;
      state.selectedCol = baseCol;
      moveFocusBy(0, -1);
    }
  }

  function ensureCellVisible(viewRow) {
    const viewport = el("table-viewport");
    if (!viewport || state.totalView === 0) return;
    const { rowHeight, scale } = getVirtualMetrics();
    const top = viewRow * rowHeight * scale;
    const bottom = top + rowHeight * scale;
    if (top < viewport.scrollTop) {
      viewport.scrollTop = Math.max(0, Math.floor(top));
    } else if (bottom > viewport.scrollTop + viewport.clientHeight) {
      viewport.scrollTop = Math.max(0, Math.ceil(bottom - viewport.clientHeight));
    }
  }

  function focusCell(viewRow, colIdx, scrollIntoView, extendSelection) {
    if (!state.summary || state.totalView === 0) return;
    const colCount = Math.max(1, state.summary.col_count || 1);
    const r = Math.max(0, Math.min(state.totalView - 1, viewRow));
    const c = Math.max(0, Math.min(colCount - 1, colIdx));
    if (extendSelection && state.anchorRow >= 0 && state.anchorCol >= 0) {
      state.selectedRow = r;
      state.selectedCol = c;
    } else {
      state.selectedRow = r;
      state.selectedCol = c;
      state.anchorRow = r;
      state.anchorCol = c;
    }
    if (scrollIntoView) ensureCellVisible(r);
    renderVisibleRows();
    const td = document.querySelector(
      `.csv-table tbody tr[data-view-row="${r}"] td[data-col="${c}"]`,
    );
    if (td instanceof HTMLElement) {
      td.focus({ preventScroll: true });
      state.pendingFocusCell = null;
    } else {
      state.pendingFocusCell = { viewRow: r, col: c, scrollIntoView: false };
    }
    updateCellInspector();
  }

  function startCellEdit(viewRow, colIdx, initialChar) {
    if (!state.summary || !state.editable) return;
    if (viewRow < 0 || colIdx < 0 || viewRow >= state.totalView) return;
    const entry = state.cache.get(viewRow);
    if (!entry) return;
    if (state.editingCell) {
      if (state.editingCell.viewRow === viewRow && state.editingCell.col === colIdx) return;
      commitActiveEdit("none");
    }

    const td = document.querySelector(
      `.csv-table tbody tr[data-view-row="${viewRow}"] td[data-col="${colIdx}"]`,
    );
    if (!(td instanceof HTMLElement)) {
      ensureCellVisible(viewRow);
      renderVisibleRows();
      return;
    }

    const rawVal = String(entry.cells[colIdx] ?? "");
    const useTextarea = rawVal.includes("\n") || rawVal.includes("\r");
    const editor = document.createElement(useTextarea ? "textarea" : "input");
    if (!useTextarea) editor.type = "text";
    editor.className = useTextarea
      ? "csv-cell-editor csv-cell-editor-multiline"
      : "csv-cell-editor";
    editor.value = typeof initialChar === "string" ? initialChar : rawVal;
    editor.spellcheck = false;
    editor.setAttribute("aria-label", `Editing row ${entry.num}, column ${colIdx + 1}`);

    state.editingCell = {
      viewRow,
      col: colIdx,
      originalValue: rawVal,
      inputEl: editor,
      committing: false,
      tdEl: td,
    };

    td.textContent = "";
    td.classList.add("cell-editing");
    td.appendChild(editor);
    editor.focus({ preventScroll: true });
    if (typeof initialChar === "string") {
      const len = editor.value.length;
      editor.setSelectionRange(len, len);
    } else {
      editor.select();
    }

    editor.addEventListener("input", () => {
      updateFormulaBadge(editor.value);
    });

    editor.addEventListener("keydown", (e) => {
      if (!state.editingCell || state.editingCell.inputEl !== editor) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        cancelActiveEdit();
      } else if (e.key === "Enter" && (!useTextarea || !e.shiftKey)) {
        e.preventDefault();
        e.stopPropagation();
        commitActiveEdit("down");
      } else if (e.key === "Tab") {
        e.preventDefault();
        e.stopPropagation();
        commitActiveEdit(e.shiftKey ? "left" : "right");
      }
    });

    editor.addEventListener("blur", () => {
      if (
        state.editingCell &&
        state.editingCell.inputEl === editor &&
        !state.editingCell.committing
      ) {
        commitActiveEdit("none");
      }
    });
  }

  function cancelActiveEdit() {
    const ed = state.editingCell;
    if (!ed || ed.committing) return;
    ed.committing = true;
    state.editingCell = null;
    const { viewRow, col, originalValue, tdEl } = ed;
    if (tdEl && tdEl.isConnected) {
      tdEl.classList.remove("cell-editing");
      tdEl.textContent = originalValue;
      tdEl.focus({ preventScroll: true });
    }
    updateFormulaBadge(originalValue);
    focusCell(viewRow, col, false);
  }

  function commitActiveEdit(moveDir) {
    const ed = state.editingCell;
    if (!ed || ed.committing) return;
    ed.committing = true;
    const { viewRow, col, originalValue, inputEl, tdEl } = ed;
    const nextValue = inputEl.value;
    state.editingCell = null;

    if (tdEl && tdEl.isConnected) {
      tdEl.classList.remove("cell-editing");
      tdEl.textContent = nextValue;
    }

    if (utf8ByteLength(nextValue) > MAX_CELL_EDIT_BYTES) {
      if (tdEl && tdEl.isConnected) tdEl.textContent = originalValue;
      CaelUI.showToast("Cell value exceeds maximum editable size (200 KB).");
      focusCell(viewRow, col, false);
      return;
    }

    if (nextValue === originalValue) {
      if (moveDir && moveDir !== "none") {
        applyMoveDir(viewRow, col, moveDir);
      } else if (tdEl && tdEl.isConnected) {
        tdEl.focus({ preventScroll: true });
      }
      return;
    }

    ipcSend("edit_cell", {
      doc_version: state.docVersion,
      query_id: state.queryId,
      view_row: viewRow,
      col,
      value: nextValue,
      move_dir: moveDir || "none",
    });
  }

  function renderVisibleRows() {
    const tbody = el("table-body");
    if (!tbody || !state.summary) return;

    if (state.editingCell) {
      // Keep active inline editor mounted instead of wiping it mid-keystroke.
      return;
    }

    const colCount = Math.max(1, state.summary.col_count || 1);
    const totalCols = colCount + 1;
    const { start, end, topPx, bottomPx } = computeVisibleWindow();

    requestMissingRows(start, end);

    const rovingRow = Math.max(state.selectedRow, 0);
    const rovingCol = Math.max(state.selectedCol, 0);

    const frag = document.createDocumentFragment();
    if (state.totalView === 0) {
      const emptyTr = document.createElement("tr");
      emptyTr.className = "csv-empty-results";
      emptyTr.setAttribute("role", "row");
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
      tr.setAttribute("role", "row");
      tr.setAttribute("aria-rowindex", String(v + 2));
      tr.setAttribute("data-view-row", String(v));

      const rnTd = document.createElement("td");
      rnTd.className = "col-rownum";
      rnTd.id = `rn-${v}`;
      rnTd.setAttribute("role", "rowheader");
      rnTd.setAttribute("aria-colindex", "1");
      rnTd.textContent = entry ? formatNumber(entry.num) : "…";
      const rowNumForMenu = v;
      rnTd.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        openCellContextMenu(rowNumForMenu, Math.max(0, state.selectedCol), rnTd.id);
      });
      tr.appendChild(rnTd);

      const cells = entry ? entry.cells : [];
      for (let c = 0; c < colCount; c++) {
        const td = document.createElement("td");
        const val = entry ? String(cells[c] ?? "") : "";
        td.id = `cell-${v}-${c}`;
        td.setAttribute("role", "gridcell");
        td.setAttribute("aria-colindex", String(c + 2));
        td.setAttribute("data-col", String(c));
        td.textContent = val;
        td.tabIndex = v === rovingRow && c === rovingCol ? 0 : -1;
        if (val) td.title = val;
        if (state.rightAlignedCols.has(c)) {
          td.classList.add("cell-numeric");
        }
        const bounds = getSelectionBounds();
        if (v === state.selectedRow && c === state.selectedCol) {
          td.classList.add("cell-selected");
        } else if (bounds && v >= bounds.r0 && v <= bounds.r1 && c >= bounds.c0 && c <= bounds.c1) {
          td.classList.add("cell-in-range");
        }
        const rowIdx = v;
        const colIdx = c;
        td.addEventListener("mousedown", (e) => {
          if (e.button !== 0 || state.editingCell) return;
          if (e.shiftKey && state.anchorRow >= 0 && state.anchorCol >= 0) {
            e.preventDefault();
            state.selectedRow = rowIdx;
            state.selectedCol = colIdx;
            updateSelectionClassesInDom();
            td.focus({ preventScroll: true });
            updateCellInspector();
          } else {
            state.anchorRow = rowIdx;
            state.anchorCol = colIdx;
            state.selectedRow = rowIdx;
            state.selectedCol = colIdx;
            state.draggingSelection = true;
            updateSelectionClassesInDom();
            td.focus({ preventScroll: true });
            updateCellInspector();
          }
        });
        td.addEventListener("mouseenter", () => {
          if (!state.draggingSelection || state.editingCell) return;
          if (state.selectedRow === rowIdx && state.selectedCol === colIdx) return;
          state.selectedRow = rowIdx;
          state.selectedCol = colIdx;
          updateSelectionClassesInDom();
          updateCellInspector();
        });
        td.addEventListener("dblclick", () => {
          selectCell(rowIdx, colIdx, td);
          if (state.editable) startCellEdit(rowIdx, colIdx);
        });
        td.addEventListener("contextmenu", (e) => {
          e.preventDefault();
          const b = getSelectionBounds();
          const insideRange = Boolean(
            b && rowIdx >= b.r0 && rowIdx <= b.r1 && colIdx >= b.c0 && colIdx <= b.c1,
          );
          if (!insideRange) {
            selectCell(rowIdx, colIdx, td);
          }
          openCellContextMenu(rowIdx, colIdx, td.id);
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
    state.selectedRow = viewRow;
    state.selectedCol = colIdx;
    state.anchorRow = viewRow;
    state.anchorCol = colIdx;
    updateSelectionClassesInDom();
    if (tdEl) {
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

    let seededNumericAlign = false;
    profile.columns.forEach((col) => {
      if (
        !state.userAlignedCols.has(col.index) &&
        (col.inferred_type === "Integer" || col.inferred_type === "Float")
      ) {
        if (!state.rightAlignedCols.has(col.index)) {
          state.rightAlignedCols.add(col.index);
          seededNumericAlign = true;
        }
      }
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
    if (seededNumericAlign && state.summary) {
      renderVisibleRows();
    }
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
      description:
        BOOT.description ||
        "Fast, offline CSV, TSV & delimited-table viewer, filterable grid, column profiler, and formula-safe exporter.",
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
        title: "New Empty CSV",
        sub: "Ctrl+N",
        run: () => triggerNewUntitled(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Open CSV / TSV File…",
        sub: "Ctrl+O",
        run: () => {
          commitActiveEdit("none");
          ipcSend("open_dialog");
        },
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Save",
        sub: "Ctrl+S",
        run: () => triggerSave(false),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Save As…",
        sub: "Ctrl+Shift+S",
        run: () => triggerSave(true),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Undo",
        sub: "Ctrl+Z",
        run: () => triggerUndo(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Redo",
        sub: "Ctrl+Y",
        run: () => triggerRedo(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Insert Row Below",
        sub: "Edit",
        run: () => triggerInsertRow("below"),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Delete Selected Row",
        sub: "Edit",
        run: () => triggerDeleteRow(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Insert Column Right",
        sub: "Edit",
        run: () => triggerInsertColumn("right"),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Rename Selected Column…",
        sub: "Edit",
        run: () => openRenameColumnModal(),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Delete Selected Column",
        sub: "Edit",
        run: () => triggerDeleteColumn(),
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
        title: "Find & Replace…",
        sub: "Ctrl+H",
        run: () => toggleReplaceBar(true),
      },
      {
        mode: "commands",
        badge: "Cmd",
        title: "Reset All Column Widths",
        sub: "Layout",
        run: () => resetAllColumnWidths(),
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
        hideDiagnosticBanner();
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
        state.editingCell = null;
        state.docVersion = p.doc_version;
        state.queryId = p.query_id || 0;
        state.delimiterOverride =
          typeof p.delimiter_override === "string" ? p.delimiter_override : "auto";
        state.summary = p.summary;
        syncSummaryFlags(p.summary);
        state.totalView = p.summary ? p.summary.data_row_count || 0 : 0;
        state.sortCol = null;
        state.sortDesc = false;
        state.externalConflict = false;
        state.externalMissing = false;
        state.readOnlyReloadAvailable = false;
        state.cache.clear();
        state.inFlightStart = -1;
        state.inFlightEnd = -1;
        state.selectedRow = state.totalView > 0 ? 0 : -1;
        state.selectedCol =
          p.summary && (p.summary.col_count || 0) > 0 && state.totalView > 0 ? 0 : -1;
        state.anchorRow = state.selectedRow;
        state.anchorCol = state.selectedCol;
        state.colWidths = new Array(Math.max(1, p.summary?.col_count || 1)).fill(DEFAULT_COL_WIDTH);
        state.rightAlignedCols.clear();
        state.userAlignedCols.clear();
        state.pendingFocusCell = null;
        state.profileLoadedForDoc = -1;
        state.profileStale = false;

        el("empty-state")?.classList.add("hidden");
        el("table-shell")?.classList.remove("hidden");
        el("cell-inspector")?.classList.remove("hidden");
        syncReplaceButtons();
        renderConflictBanner();
        if (!state.editable && state.readOnlyReason) {
          showDiagnosticBanner(state.readOnlyReason);
        } else {
          hideDiagnosticBanner();
        }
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
      case "doc_saved": {
        if (p.doc_version !== state.docVersion) return;
        state.summary = p.summary;
        syncSummaryFlags(p.summary);
        hideDiagnosticBanner();
        renderToolbar();
        updateStatusBar();
        renderTableHeader();
        break;
      }
      case "edit_state": {
        if (p.doc_version !== state.docVersion || !state.summary) return;
        state.dirty = Boolean(p.dirty);
        state.canUndo = Boolean(p.can_undo);
        state.canRedo = Boolean(p.can_redo);
        state.summary.dirty = state.dirty;
        state.summary.can_undo = state.canUndo;
        state.summary.can_redo = state.canRedo;
        if (typeof p.data_row_count === "number") state.summary.data_row_count = p.data_row_count;
        if (typeof p.col_count === "number") state.summary.col_count = p.col_count;
        if (typeof p.file_size === "number") state.summary.file_size = p.file_size;
        renderToolbar();
        updateStatusBar();
        break;
      }
      case "cell_edited": {
        if (p.doc_version !== state.docVersion || p.query_id !== state.queryId) return;
        if (!state.summary) return;
        const vr = Number(p.view_row);
        const col = Number(p.col);
        const val = String(p.value ?? "");
        state.dirty = Boolean(p.dirty);
        state.canUndo = Boolean(p.can_undo);
        state.canRedo = Boolean(p.can_redo);
        state.summary.dirty = state.dirty;
        state.summary.can_undo = state.canUndo;
        state.summary.can_redo = state.canRedo;
        const entry = state.cache.get(vr);
        if (entry && Array.isArray(entry.cells)) {
          while (entry.cells.length <= col) entry.cells.push("");
          entry.cells[col] = val;
        }
        if (p.changed) {
          markProfileStale();
        }
        if (p.formula_toast) {
          CaelUI.showToast(
            "Warning: cell starts with a formula trigger (neutralized on Safe Copy/Export).",
          );
        }
        renderToolbar();
        updateStatusBar();
        if (p.move_dir && p.move_dir !== "none") {
          applyMoveDir(vr, col, p.move_dir);
        } else {
          renderVisibleRows();
          updateCellInspector();
        }
        break;
      }
      case "table_mutated": {
        if (p.doc_version !== state.docVersion) return;
        state.editingCell = null;
        state.summary = p.summary;
        syncSummaryFlags(p.summary);
        if (typeof p.query_id === "number") state.queryId = p.query_id;
        if ("filter_column" in p) state.filterCol = p.filter_column;
        if ("sort_column" in p) state.sortCol = p.sort_column;
        if (typeof p.sort_desc === "boolean") state.sortDesc = p.sort_desc;
        state.totalView =
          typeof p.total_view === "number" ? p.total_view : p.summary?.data_row_count || 0;
        state.cache.clear();
        state.inFlightStart = -1;
        state.inFlightEnd = -1;
        if (typeof p.focus_view_row === "number") {
          state.selectedRow = Math.max(0, Math.min(state.totalView - 1, p.focus_view_row));
        } else if (state.totalView === 0) {
          state.selectedRow = -1;
        } else if (state.selectedRow >= state.totalView) {
          state.selectedRow = state.totalView - 1;
        }
        const colCount = p.summary?.col_count || 0;
        ensureColWidthsLength(Math.max(1, colCount));
        if (typeof p.focus_col === "number") {
          state.selectedCol = Math.max(0, Math.min(colCount - 1, p.focus_col));
        } else if (colCount === 0) {
          state.selectedCol = -1;
        } else if (state.selectedCol >= colCount) {
          state.selectedCol = colCount - 1;
        }
        state.anchorRow = state.selectedRow;
        state.anchorCol = state.selectedCol;
        if (state.selectedRow >= 0 && state.selectedCol >= 0) {
          state.pendingFocusCell = {
            viewRow: state.selectedRow,
            col: state.selectedCol,
            scrollIntoView: false,
          };
        }
        populateFilterColumns();
        if (el("filter-col")) {
          el("filter-col").value = state.filterCol === null ? "all" : String(state.filterCol);
        }
        syncReplaceButtons();
        renderToolbar();
        renderTableHeader();
        updateStatusBar();
        updateCellInspector();
        renderVisibleRows();
        markProfileStale();
        break;
      }
      case "external_conflict": {
        state.externalConflict = Boolean(p.conflict);
        state.externalMissing = Boolean(p.missing);
        state.readOnlyReloadAvailable = Boolean(p.read_only_reload);
        renderConflictBanner();
        break;
      }
      case "query_ready": {
        if (p.doc_version !== state.docVersion || p.query_id !== state.queryId) {
          return;
        }
        setBusy(false);
        state.totalView = p.filtered_count || 0;
        if ("filter_column" in p) state.filterCol = p.filter_column;
        if ("sort_column" in p) state.sortCol = p.sort_column;
        if (typeof p.sort_desc === "boolean") state.sortDesc = p.sort_desc;
        state.cache.clear();
        state.inFlightStart = -1;
        state.inFlightEnd = -1;
        const preserve = Boolean(p.preserve_scroll);
        if (preserve) {
          if (p.row_hidden_by_filter) {
            CaelUI.announce("Edited row no longer matches active filter.");
            state.selectedRow =
              state.totalView > 0
                ? Math.min(Math.max(0, state.selectedRow), state.totalView - 1)
                : -1;
          } else if (typeof p.focus_view_row === "number") {
            const targetRow = p.focus_view_row;
            const targetCol =
              typeof p.focus_col === "number" ? p.focus_col : Math.max(0, state.selectedCol);
            state.selectedRow = targetRow;
            state.selectedCol = targetCol;
            if (p.move_dir && p.move_dir !== "none") {
              applyMoveDir(targetRow, targetCol, p.move_dir);
            } else {
              state.pendingFocusCell = { viewRow: targetRow, col: targetCol, scrollIntoView: true };
            }
          }
        } else {
          state.selectedRow = -1;
          state.selectedCol = -1;
          const vp = el("table-viewport");
          if (vp) vp.scrollTop = 0;
        }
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
        if (state.pendingFocusCell) {
          const pf = state.pendingFocusCell;
          const td = document.querySelector(
            `.csv-table tbody tr[data-view-row="${pf.viewRow}"] td[data-col="${pf.col}"]`,
          );
          if (td instanceof HTMLElement) {
            state.pendingFocusCell = null;
            td.focus({ preventScroll: true });
          }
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
      case "find_match_result": {
        if (p.doc_version !== state.docVersion || p.query_id !== state.queryId) {
          return;
        }
        if (p.found && typeof p.view_row === "number" && typeof p.col === "number") {
          focusCell(p.view_row, p.col, true, false);
          CaelUI.announce(
            `Match at row ${p.view_row + 1}, column ${p.col + 1}${p.wrapped ? " (wrapped)" : ""}`,
          );
          if (p.wrapped) {
            CaelUI.showToast("Wrapped around to match.");
          }
        } else {
          CaelUI.showToast("No matching cells found.");
        }
        break;
      }
      case "toast": {
        CaelUI.showToast(p.message || "");
        break;
      }
    }
  }

  function wireUi() {
    el("diagnostic-banner-close")?.addEventListener("click", () => hideDiagnosticBanner());
    el("btn-empty-open")?.addEventListener("click", () => ipcSend("open_dialog"));
    el("btn-empty-new")?.addEventListener("click", () => triggerNewUntitled());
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
    el("find-input")?.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        triggerFindMatch(e.shiftKey);
      }
    });
    el("replace-input")?.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        triggerFindMatch(e.shiftKey);
      }
    });
    el("btn-replace-toggle")?.addEventListener("click", () => toggleReplaceBar());
    el("btn-find-next")?.addEventListener("click", () => triggerFindMatch(false));
    el("btn-find-prev")?.addEventListener("click", () => triggerFindMatch(true));
    el("btn-replace-one")?.addEventListener("click", () => triggerReplaceOne());
    el("btn-replace-all")?.addEventListener("click", () => triggerReplaceAll());
    el("replace-whole-cell")?.addEventListener("change", (e) => {
      state.wholeCell = Boolean(e.target.checked);
    });
    window.addEventListener("mouseup", () => {
      state.draggingSelection = false;
    });
    document.addEventListener("paste", (e) => {
      if (!state.summary || !state.editable || state.editingCell) return;
      const active = document.activeElement;
      if (
        active instanceof HTMLElement &&
        active.closest('input, textarea, select, [contenteditable="true"]')
      ) {
        return;
      }
      if (state.selectedRow < 0 || state.selectedCol < 0) return;
      const raw = e.clipboardData ? e.clipboardData.getData("text/plain") : "";
      if (!raw) return;
      e.preventDefault();
      if (utf8ByteLength(raw) > MAX_PASTE_IPC_BYTES) {
        CaelUI.showToast("Clipboard paste is too large (max ~900 KB).");
        return;
      }
      const b = getSelectionBounds() || { r0: state.selectedRow, c0: state.selectedCol };
      ipcSend("paste_grid", {
        doc_version: state.docVersion,
        query_id: state.queryId,
        start_view_row: b.r0,
        start_col: b.c0,
        raw_text: raw,
        expand_grid: true,
      });
    });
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

    // Editable Cell Inspector (Ctrl+Enter or blur commits; Esc reverts)
    const inspEl = el("inspector-value");
    if (inspEl) {
      inspEl.addEventListener("input", () => {
        updateFormulaBadge(inspEl.value);
      });
      inspEl.addEventListener("blur", commitInspectorIfDirty);
      inspEl.addEventListener("keydown", (e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          inspEl.value = state.inspectorOriginalVal;
          updateFormulaBadge(state.inspectorOriginalVal);
          focusCell(state.selectedRow, state.selectedCol, false);
        } else if (e.key === "Enter" && e.ctrlKey) {
          e.preventDefault();
          commitInspectorIfDirty();
          focusCell(state.selectedRow, state.selectedCol, false);
        }
      });
    }

    // Keyboard grid navigation + inline editing on the table region
    const tableEl = el("data-table");
    if (tableEl) {
      tableEl.addEventListener("keydown", (e) => {
        if (state.editingCell || !state.summary || state.totalView === 0) return;
        if (
          e.target instanceof HTMLElement &&
          e.target.closest("input, textarea, select, button")
        ) {
          return;
        }
        if (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === "a") {
          e.preventDefault();
          state.anchorRow = 0;
          state.anchorCol = 0;
          state.selectedRow = state.totalView - 1;
          state.selectedCol = Math.max(0, (state.summary.col_count || 1) - 1);
          updateSelectionClassesInDom();
          updateCellInspector();
        } else if (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === "c") {
          const sel = window.getSelection();
          if (sel && String(sel).length > 0) return;
          e.preventDefault();
          if (isMultiCellSelection()) {
            triggerCopyRange(true, "tsv");
          } else if (state.selectedRow >= 0 && state.selectedCol >= 0) {
            ipcSend("copy_cell", {
              doc_version: state.docVersion,
              query_id: state.queryId,
              view_row: state.selectedRow,
              col: state.selectedCol,
              safe: true,
            });
          }
        } else if (e.ctrlKey && e.key === "Home") {
          e.preventDefault();
          focusCell(0, 0, true, e.shiftKey);
        } else if (e.ctrlKey && e.key === "End") {
          e.preventDefault();
          focusCell(
            state.totalView - 1,
            Math.max(0, (state.summary.col_count || 1) - 1),
            true,
            e.shiftKey,
          );
        } else if (e.key === "ArrowDown") {
          e.preventDefault();
          moveFocusBy(1, 0, e.shiftKey);
        } else if (e.key === "ArrowUp") {
          e.preventDefault();
          moveFocusBy(-1, 0, e.shiftKey);
        } else if (e.key === "ArrowRight") {
          e.preventDefault();
          moveFocusBy(0, 1, e.shiftKey);
        } else if (e.key === "ArrowLeft") {
          e.preventDefault();
          moveFocusBy(0, -1, e.shiftKey);
        } else if (e.key === "Home") {
          e.preventDefault();
          focusCell(Math.max(state.selectedRow, 0), 0, true, e.shiftKey);
        } else if (e.key === "End") {
          e.preventDefault();
          focusCell(
            Math.max(state.selectedRow, 0),
            Math.max(0, (state.summary.col_count || 1) - 1),
            true,
            e.shiftKey,
          );
        } else if (e.key === "PageDown") {
          e.preventDefault();
          const vp = el("table-viewport");
          const pageRows = Math.max(1, Math.floor((vp?.clientHeight || 400) / getRowHeight() - 1));
          moveFocusBy(pageRows, 0, e.shiftKey);
        } else if (e.key === "PageUp") {
          e.preventDefault();
          const vp = el("table-viewport");
          const pageRows = Math.max(1, Math.floor((vp?.clientHeight || 400) / getRowHeight() - 1));
          moveFocusBy(-pageRows, 0, e.shiftKey);
        } else if ((e.key === "F2" || e.key === "Enter") && !e.ctrlKey && !e.altKey) {
          if (state.editable && state.selectedRow >= 0 && state.selectedCol >= 0) {
            e.preventDefault();
            startCellEdit(state.selectedRow, state.selectedCol);
          }
        } else if ((e.key === "Delete" || e.key === "Backspace") && !e.ctrlKey && !e.altKey) {
          if (state.editable && state.selectedRow >= 0 && state.selectedCol >= 0) {
            e.preventDefault();
            if (isMultiCellSelection()) {
              triggerClearRange();
            } else {
              const entry = state.cache.get(state.selectedRow);
              const cur =
                entry && Array.isArray(entry.cells)
                  ? String(entry.cells[state.selectedCol] ?? "")
                  : "";
              if (cur !== "") {
                ipcSend("edit_cell", {
                  doc_version: state.docVersion,
                  query_id: state.queryId,
                  view_row: state.selectedRow,
                  col: state.selectedCol,
                  value: "",
                  move_dir: "none",
                });
              }
            }
          }
        } else if ((e.key === "F10" && e.shiftKey) || e.key === "ContextMenu") {
          if (state.selectedRow >= 0 && state.selectedCol >= 0) {
            e.preventDefault();
            openCellContextMenu(
              state.selectedRow,
              state.selectedCol,
              `cell-${state.selectedRow}-${state.selectedCol}`,
            );
          }
        }
      });
    }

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
          if (state.editingCell) {
            commitActiveEdit("none");
          }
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
      onNew: () => triggerNewUntitled(),
      onOpen: () => {
        commitActiveEdit("none");
        ipcSend("open_dialog");
      },
      onSave: () => triggerSave(false),
      onSaveAs: () => triggerSave(true),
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
      extra: (e, { inEditable, ctrl, key }) => {
        if (ctrl && !e.shiftKey && key === "h") {
          e.preventDefault();
          toggleReplaceBar(true);
          return;
        }
        if (inEditable || state.editingCell) return;
        if (ctrl && !e.shiftKey && key === "z") {
          e.preventDefault();
          triggerUndo();
        } else if ((ctrl && !e.shiftKey && key === "y") || (ctrl && e.shiftKey && key === "z")) {
          e.preventDefault();
          triggerRedo();
        }
      },
      onEscape: () => {
        if (state.editingCell) {
          cancelActiveEdit();
          return true;
        }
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
