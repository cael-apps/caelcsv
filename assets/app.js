(() => {
  "use strict";

  const CaelUI = window.CaelUI;
  const I18n = window.CaelI18n;
  const BOOT = window.__BOOT__ || {};

  function tStr(key, fallback, vars) {
    if (I18n && typeof I18n.t === "function") {
      const val = I18n.t(key, vars);
      if (typeof val === "string" && val !== key) return val;
    }
    if (typeof fallback === "string" && vars && typeof vars === "object") {
      return fallback.replace(/\{([A-Za-z0-9_]+)\}/g, (match, name) =>
        Object.hasOwn(vars, name) ? String(vars[name]) : match,
      );
    }
    return fallback !== undefined ? fallback : key;
  }

  if (I18n && typeof I18n.init === "function") {
    I18n.init(BOOT.i18n);
  }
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
    lastProfile: null,
    profileTimer: 0,
    filterTimer: 0,
    scrollRaf: 0,
    scrollEndTimer: 0,
    memoryTimer: 0,
    lastRamBytes: null,
    lastMetricsText: "",
    busyKind: null,
    busyName: "",
    busyLabel: "",
    config: Object.assign({ accentLight: "default", accentDark: "default" }, BOOT.config || {}),
    themes: Array.isArray(BOOT.themes) ? BOOT.themes : [],
    themeWarnings: Array.isArray(BOOT.themeWarnings) ? BOOT.themeWarnings : [],
    recentFiles: Array.isArray(BOOT.recentFiles) ? BOOT.recentFiles : [],
    isRegistered: Boolean(BOOT.isRegistered),
    systemFonts: null,
    loadingSystemFonts: false,
    userFonts: BOOT.userFonts || { generation: 0, families: [], faces: [], warnings: [] },
    activeFontPrefsApi: null,
    activeThemeActionsApi: null,
    activeAccentPrefsApi: null,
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

    let maxW =
      measure(
        headers[colIdx] ||
          tStr("caelcsv.table.column_n", "Column {index}", { index: formatNumber(colIdx + 1) }),
      ) + 30;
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
      CaelUI.showToast(
        tStr("caelcsv.toast.cell_size_limit", "Cell value exceeds maximum editable size (200 KB)."),
      );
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
    const curName = String(
      headers[c] ??
        tStr("caelcsv.table.column_n", "Column {index}", { index: formatNumber(c + 1) }),
    );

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
    title.textContent = tStr("caelcsv.rename.title", "Rename Column {index}", {
      index: formatNumber(c + 1),
    });
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "tb-btn";
    closeBtn.setAttribute(
      "aria-label",
      tStr("caelcsv.a11y.close_rename_dialog", "Close rename dialog"),
    );
    closeBtn.textContent = "✕";
    header.appendChild(title);
    header.appendChild(closeBtn);

    const form = document.createElement("form");
    form.className = "rename-col-form";
    const label = document.createElement("label");
    label.className = "rename-col-label";
    label.setAttribute("for", "rename-col-input");
    label.textContent = tStr("caelcsv.rename.label", "Column header name");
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
    cancelBtn.textContent = tStr("common.dialog.cancel", "Cancel");
    const saveBtn = document.createElement("button");
    saveBtn.type = "submit";
    saveBtn.className = "about-btn about-btn-primary";
    saveBtn.textContent = tStr("caelcsv.rename.submit", "Rename");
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
        CaelUI.showToast(
          tStr(
            "caelcsv.toast.col_name_size_limit",
            "Column name exceeds maximum editable size (200 KB).",
          ),
        );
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
      msg.textContent = tStr("caelcsv.conflict.deleted", "This file was deleted or moved on disk.");
      const saveAsBtn = document.createElement("button");
      saveAsBtn.type = "button";
      saveAsBtn.className = "tb-btn conflict-btn-reload";
      saveAsBtn.textContent = tStr("caelcsv.menu.save_as", "Save As…");
      saveAsBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "save_as",
        });
      });
      const keepBtn = document.createElement("button");
      keepBtn.type = "button";
      keepBtn.className = "tb-btn";
      keepBtn.textContent = tStr("caelcsv.conflict.keep_edits", "Keep My Edits");
      keepBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "keep",
        });
      });
      actions.appendChild(saveAsBtn);
      actions.appendChild(keepBtn);
    } else if (state.readOnlyReloadAvailable) {
      msg.textContent = tStr(
        "caelcsv.conflict.readonly_changed",
        "This file changed on disk. Reload to view the latest contents.",
      );
      const reloadBtn = document.createElement("button");
      reloadBtn.type = "button";
      reloadBtn.className = "tb-btn conflict-btn-reload";
      reloadBtn.textContent = tStr("caelcsv.conflict.reload", "Reload from Disk");
      reloadBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "reload",
        });
      });
      const dismissBtn = document.createElement("button");
      dismissBtn.type = "button";
      dismissBtn.className = "tb-btn";
      dismissBtn.textContent = tStr("caelcsv.conflict.dismiss", "Dismiss");
      dismissBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "keep",
        });
      });
      actions.appendChild(reloadBtn);
      actions.appendChild(dismissBtn);
    } else {
      msg.textContent = tStr(
        "caelcsv.conflict.dirty_changed",
        "This file changed on disk while you have unsaved edits.",
      );
      const reloadBtn = document.createElement("button");
      reloadBtn.type = "button";
      reloadBtn.className = "tb-btn conflict-btn-reload";
      reloadBtn.textContent = tStr("caelcsv.conflict.reload", "Reload from Disk");
      reloadBtn.addEventListener("click", () => {
        ipcSend("resolve_conflict", {
          doc_version: state.docVersion,
          resolution: "reload",
        });
      });
      const keepBtn = document.createElement("button");
      keepBtn.type = "button";
      keepBtn.className = "tb-btn";
      keepBtn.textContent = tStr("caelcsv.conflict.keep_edits", "Keep My Edits");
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
    copyToClipboard(p, tStr("caelcsv.toast.copied_file_path", "Copied file path."));
  }

  function syncMemoryPolling() {
    if (state.memoryTimer) {
      clearInterval(state.memoryTimer);
      state.memoryTimer = 0;
    }
    if (!state.config.showMemoryMetrics) {
      state.lastRamBytes = null;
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

  function formatNumber(n, opts) {
    const v = Number(n);
    if (!Number.isFinite(v)) return "0";
    if (I18n && typeof I18n.formatNumber === "function") {
      return I18n.formatNumber(v, opts);
    }
    return String(v);
  }

  function formatPercent(n, opts) {
    const v = Number(n);
    if (!Number.isFinite(v)) return "0%";
    if (I18n && typeof I18n.formatPercent === "function") {
      return I18n.formatPercent(v, opts);
    }
    return `${(v * 100).toFixed(0)}%`;
  }

  function formatBytes(bytes) {
    if (I18n && typeof I18n.formatBytes === "function") {
      return I18n.formatBytes(bytes);
    }
    const b = Number(bytes) || 0;
    if (b < 1024) return `${b} B`;
    if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
    if (b < 1024 * 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(1)} MB`;
    return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }

  function createLtrBdi(text, extraClass) {
    const bdi = document.createElement("bdi");
    bdi.className = extraClass ? `cael-ltr-isolate ${extraClass}` : "cael-ltr-isolate";
    bdi.dir = "ltr";
    bdi.textContent = String(text ?? "");
    return bdi;
  }

  function appendTemplateWithNodes(container, template, nodeMap) {
    const s = String(template ?? "");
    const len = s.length;
    const usedNodes = new Set();
    let i = 0;
    let nextOpen = -2;
    let nextClose = -2;
    const hasMap = Boolean(nodeMap && typeof nodeMap === "object");

    const findOpen = (start) => {
      if (nextOpen === -2 || (nextOpen !== -1 && nextOpen < start)) {
        nextOpen = s.indexOf("{", start);
      }
      return nextOpen;
    };
    const findClose = (start) => {
      if (nextClose === -2 || (nextClose !== -1 && nextClose < start)) {
        nextClose = s.indexOf("}", start);
      }
      return nextClose;
    };

    const appendText = (txt) => {
      if (txt) container.appendChild(document.createTextNode(txt));
    };

    while (i < len) {
      const ch = s[i];
      if (ch === "{") {
        if (i + 1 < len && s[i + 1] === "{") {
          appendText("{");
          i += 2;
          continue;
        }
        const openIdx = findOpen(i + 1);
        const closeIdx = findClose(i + 1);
        if (openIdx !== -1 && (closeIdx === -1 || openIdx < closeIdx)) {
          appendText(s.slice(i, openIdx));
          i = openIdx;
          continue;
        }
        if (closeIdx !== -1) {
          const name = s.slice(i + 1, closeIdx);
          if (hasMap && Object.hasOwn(nodeMap, name)) {
            const val = nodeMap[name];
            if (val instanceof Node) {
              const nodeToInsert = usedNodes.has(val) ? val.cloneNode(true) : val;
              usedNodes.add(val);
              container.appendChild(nodeToInsert);
            } else {
              appendText(String(val ?? ""));
            }
          } else {
            appendText(s.slice(i, closeIdx + 1));
          }
          i = closeIdx + 1;
          continue;
        }
        appendText(s.slice(i));
        break;
      }
      if (ch === "}") {
        if (i + 1 < len && s[i + 1] === "}") {
          appendText("}");
          i += 2;
          continue;
        }
        appendText("}");
        i += 1;
        continue;
      }
      const openIdx = findOpen(i);
      const closeIdx = findClose(i);
      let nextStop = len;
      if (openIdx !== -1 && openIdx < nextStop) nextStop = openIdx;
      if (closeIdx !== -1 && closeIdx < nextStop) nextStop = closeIdx;
      appendText(s.slice(i, nextStop));
      i = nextStop;
    }
  }

  function renderRamMetricsInto(ramEl) {
    if (!ramEl) return;
    ramEl.textContent = "";
    if (!state.config.showMemoryMetrics || state.lastRamBytes === null) return;
    appendTemplateWithNodes(ramEl, tStr("caelcsv.status.ram_metrics", "RAM {size}"), {
      size: createLtrBdi(formatBytes(state.lastRamBytes)),
    });
  }

  function appendWithCodeTokens(container, text, tokens) {
    let remaining = String(text ?? "");
    while (remaining.length > 0) {
      let bestIdx = -1;
      let bestTok = "";
      for (const tok of tokens) {
        const idx = remaining.indexOf(tok);
        if (idx !== -1 && (bestIdx === -1 || idx < bestIdx)) {
          bestIdx = idx;
          bestTok = tok;
        }
      }
      if (bestIdx === -1) {
        container.appendChild(document.createTextNode(remaining));
        break;
      }
      if (bestIdx > 0) {
        container.appendChild(document.createTextNode(remaining.slice(0, bestIdx)));
      }
      const code = document.createElement("code");
      code.dir = "ltr";
      code.textContent = bestTok;
      container.appendChild(code);
      remaining = remaining.slice(bestIdx + bestTok.length);
    }
  }

  function themeModeLabel(mode) {
    if (mode === "light") return tStr("caelcsv.menu.theme_light", "Light");
    if (mode === "dark") return tStr("caelcsv.menu.theme_dark", "Dark");
    return tStr("caelcsv.menu.theme_system", "System");
  }

  function localizedDelimiterLabel(raw) {
    const s = String(raw || "");
    if (s === "Comma (,)") return tStr("caelcsv.menu.delim_comma", "Comma (,)");
    if (s === "Tab (\\t)") return tStr("caelcsv.menu.delim_tab", "Tab (\\t)");
    if (s === "Semicolon (;)") return tStr("caelcsv.menu.delim_semicolon", "Semicolon (;)");
    if (s === "Pipe (|)") return tStr("caelcsv.menu.delim_pipe", "Pipe (|)");
    if (s === "Custom") return tStr("caelcsv.menu.delim_custom", "Custom");
    return s;
  }

  function profileTypeLabel(rawType) {
    switch (String(rawType || "Empty")) {
      case "Integer":
        return tStr("caelcsv.profile.type_integer", "Integer");
      case "Float":
        return tStr("caelcsv.profile.type_float", "Float");
      case "Boolean":
        return tStr("caelcsv.profile.type_boolean", "Boolean");
      case "Text":
        return tStr("caelcsv.profile.type_text", "Text");
      case "Mixed":
        return tStr("caelcsv.profile.type_mixed", "Mixed");
      default:
        return tStr("caelcsv.profile.type_empty", "Empty");
    }
  }

  function refreshProgressLabel() {
    const txt = el("progress-label");
    if (!txt) return;
    if (state.busyKind === "indexing") {
      txt.textContent = tStr("caelcsv.progress.indexing", "Indexing {name}…", {
        name: state.busyName || tStr("caelcsv.progress.file_fallback", "file"),
      });
    } else if (state.busyKind === "custom") {
      txt.textContent = state.busyLabel || tStr("caelcsv.progress.working", "Working…");
    } else {
      txt.textContent = tStr("caelcsv.progress.loading", "Loading…");
    }
  }

  function setBusy(busy, label) {
    const wrap = el("progress-wrap");
    const txt = el("progress-label");
    if (!wrap) return;
    if (busy) {
      if (txt) txt.textContent = label || tStr("caelcsv.progress.working", "Working…");
      wrap.classList.remove("hidden");
    } else {
      state.busyKind = null;
      state.busyName = "";
      state.busyLabel = "";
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
      const styleEl = el("cael-theme-style");
      if (styleEl) styleEl.textContent = cfg.themeCss;
      CaelUI.clearAccentPreviewCss?.();
    }
    state.activeAccentPrefsApi?.sync({
      accentLight: cfg.accentLight || "default",
      accentDark: cfg.accentDark || "default",
      effectiveTheme: cfg.effectiveTheme,
    });
    CaelUI.applyFontPreferences({
      uiFont: cfg.uiFont || "default",
      monoFont: cfg.monoFont || "default",
    });
    state.activeFontPrefsApi?.updateLists({
      uiFont: cfg.uiFont || "default",
      monoFont: cfg.monoFont || "default",
    });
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

      const nameSpan = createLtrBdi(baseName, "recent-file-name");
      const pathSpan = createLtrBdi(display, "recent-file-path");
      pathSpan.title = display;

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
    const revealLabel =
      BOOT.isWindows === false
        ? tStr("caelcsv.menu.reveal_file_manager", "Reveal in File Manager")
        : tStr("caelcsv.menu.reveal_explorer", "Reveal in Explorer");
    const items = [
      {
        label: tStr("caelcsv.menu.new_empty_csv", "New Empty CSV"),
        shortcut: "Ctrl+N",
        shortcutAria: "Control+N",
        onClick: () => triggerNewUntitled(),
      },
      {
        label: tStr("caelcsv.menu.open_file", "Open File…"),
        shortcut: "Ctrl+O",
        shortcutAria: "Control+O",
        onClick: () => {
          commitActiveEdit("none");
          ipcSend("open_dialog");
        },
      },
      {
        label: tStr("caelcsv.menu.save", "Save"),
        shortcut: "Ctrl+S",
        shortcutAria: "Control+S",
        disabled: !canSave,
        onClick: () => triggerSave(false),
      },
      {
        label: tStr("caelcsv.menu.save_as", "Save As…"),
        shortcut: "Ctrl+Shift+S",
        shortcutAria: "Control+Shift+S",
        disabled: !hasDoc || !state.editable,
        onClick: () => triggerSave(true),
      },
      {
        label: tStr("caelcsv.menu.reload", "Reload"),
        shortcut: "Ctrl+R",
        shortcutAria: "Control+R",
        disabled: !hasDoc || state.isUntitled,
        onClick: () => triggerReload(),
      },
      {
        label: tStr("caelcsv.menu.export_filtered_csv", "Export Filtered CSV…"),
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
      { type: "section", label: tStr("caelcsv.menu.recent_files", "Recent Files") },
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
      items.push({
        label: tStr("caelcsv.menu.no_recent_files", "No recent files"),
        disabled: true,
      });
    }

    items.push(
      {
        label: tStr("caelcsv.menu.clear_recent_files", "Clear Recent Files"),
        disabled: !state.recentFiles || state.recentFiles.length === 0,
        onClick: () => ipcSend("clear_recent_files"),
      },
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.preferences", "Preferences…"),
        shortcut: "Ctrl+,",
        shortcutAria: "Control+Comma",
        onClick: () => openPreferences(),
      },
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.exit", "Exit"),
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
        label: tStr("caelcsv.menu.undo", "Undo"),
        shortcut: "Ctrl+Z",
        shortcutAria: "Control+Z",
        disabled: !state.canUndo,
        onClick: () => triggerUndo(),
      },
      {
        label: tStr("caelcsv.menu.redo", "Redo"),
        shortcut: "Ctrl+Y",
        shortcutAria: "Control+Y",
        disabled: !state.canRedo,
        onClick: () => triggerRedo(),
      },
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.edit_cell", "Edit Cell"),
        shortcut: "F2",
        shortcutAria: "F2",
        disabled: !canEdit || !hasCell,
        onClick: () => startCellEdit(state.selectedRow, state.selectedCol),
      },
      {
        label: tStr("caelcsv.menu.insert_row_above", "Insert Row Above"),
        disabled: !canEdit,
        onClick: () => triggerInsertRow("above"),
      },
      {
        label: tStr("caelcsv.menu.insert_row_below", "Insert Row Below"),
        disabled: !canEdit,
        onClick: () => triggerInsertRow("below"),
      },
      {
        label: tStr("caelcsv.menu.delete_row", "Delete Row"),
        disabled: !canEdit || !hasRow,
        onClick: () => triggerDeleteRow(),
      },
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.insert_col_left", "Insert Column Left"),
        disabled: !canEdit || state.selectedCol < 0,
        onClick: () => triggerInsertColumn("left"),
      },
      {
        label: tStr("caelcsv.menu.insert_col_right", "Insert Column Right"),
        disabled: !canEdit || state.selectedCol < 0,
        onClick: () => triggerInsertColumn("right"),
      },
      {
        label: tStr("caelcsv.menu.rename_col", "Rename Column…"),
        disabled: !canRename,
        onClick: () => openRenameColumnModal(),
      },
      {
        label: tStr("caelcsv.menu.delete_col", "Delete Column"),
        disabled: !canDelCol,
        onClick: () => triggerDeleteColumn(),
      },
      { type: "divider" },
      ...(isMultiCellSelection()
        ? [
            {
              label: tStr("caelcsv.menu.copy_range_tsv_safe", "Copy Range (TSV Safe)"),
              shortcut: "Ctrl+C",
              shortcutAria: "Control+C",
              onClick: () => triggerCopyRange(true, "tsv"),
            },
            {
              label: tStr("caelcsv.menu.copy_range_tsv_raw", "Copy Range (TSV Raw)"),
              onClick: () => triggerCopyRange(false, "tsv"),
            },
            {
              label: tStr("caelcsv.menu.copy_range_csv_safe", "Copy Range (CSV Safe)"),
              onClick: () => triggerCopyRange(true, "csv"),
            },
            {
              label: tStr("caelcsv.menu.clear_selected_cells", "Clear Selected Cells"),
              shortcut: "Delete",
              disabled: !canEdit,
              onClick: () => triggerClearRange(),
            },
          ]
        : [
            {
              label: tStr("caelcsv.menu.copy_cell_safe", "Copy Cell (Safe)"),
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
              label: tStr("caelcsv.menu.copy_cell_raw", "Copy Cell (Raw)"),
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
        label: tStr("caelcsv.menu.copy_row_csv_safe", "Copy Row (CSV Safe)"),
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
        label: tStr("caelcsv.menu.copy_file_path", "Copy File Path"),
        disabled: !hasDoc || state.isUntitled,
        onClick: () => copyFilePath(),
      },
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.filter_table", "Filter Table…"),
        shortcut: "Ctrl+F",
        shortcutAria: "Control+F",
        onClick: () => toggleFilterBar(true),
      },
      {
        label: tStr("caelcsv.menu.find_replace", "Find & Replace…"),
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
      ["auto", tStr("caelcsv.menu.delim_auto", "Auto")],
      [",", tStr("caelcsv.menu.delim_comma", "Comma (,)")],
      ["tab", tStr("caelcsv.menu.delim_tab", "Tab (\\t)")],
      [";", tStr("caelcsv.menu.delim_semicolon", "Semicolon (;)")],
      ["|", tStr("caelcsv.menu.delim_pipe", "Pipe (|)")],
    ];

    return [
      {
        label: tStr("caelcsv.menu.command_palette", "Command Palette…"),
        shortcut: "Ctrl+K",
        shortcutAria: "Control+K",
        onClick: () => openPalette(),
      },
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.column_profile", "Column Profile"),
        role: "menuitemcheckbox",
        checked: state.profileOpen,
        disabled: !hasDoc,
        onClick: () => toggleProfilePanel(),
      },
      {
        label: tStr("caelcsv.menu.first_row_header", "First Row is Header"),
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
      { type: "section", label: tStr("caelcsv.menu.delimiter", "Delimiter") },
      ...delimChoices.map(([val, label]) => ({
        label,
        role: "menuitemradio",
        checked: state.delimiterOverride === val,
        disabled: !hasDoc,
        onClick: () => setDelimiterChoice(val),
      })),
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.zoom_in", "Zoom In"),
        shortcut: "Ctrl+=",
        shortcutAria: "Control+Equal",
        onClick: () => adjustZoom(10),
      },
      {
        label: tStr("caelcsv.menu.zoom_out", "Zoom Out"),
        shortcut: "Ctrl+-",
        shortcutAria: "Control+Minus",
        onClick: () => adjustZoom(-10),
      },
      {
        label: tStr("caelcsv.menu.reset_zoom", "Reset Zoom"),
        shortcut: "Ctrl+0",
        shortcutAria: "Control+0",
        onClick: () => setZoomPercent(100),
      },
      { type: "divider" },
      { type: "section", label: tStr("caelcsv.menu.theme_mode", "Theme Mode") },
      ...["system", "light", "dark"].map((mode) => ({
        label: themeModeLabel(mode),
        role: "menuitemradio",
        checked: curMode === mode,
        onClick: () => {
          state.config.themeMode = mode;
          ipcSend("set_config", { key: "themeMode", value: mode });
        },
      })),
      { type: "divider" },
      {
        label: tStr("caelcsv.menu.always_on_top", "Always on Top"),
        role: "menuitemcheckbox",
        checked: Boolean(state.config.alwaysOnTop),
        shortcut: "Ctrl+Shift+P",
        shortcutAria: "Control+Shift+P",
        onClick: () => ipcSend("toggle_always_on_top"),
      },
      {
        label: tStr("caelcsv.menu.show_memory_metrics", "Show Memory Metrics"),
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
        ariaLabel: tStr("caelcsv.menu.file_aria", "File menu"),
        focusFirst,
        items: buildFileMenuItems(),
      });
    } else if (kind === "edit") {
      CaelUI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: tStr("caelcsv.menu.edit_aria", "Edit menu"),
        focusFirst,
        items: buildEditMenuItems(),
      });
    } else if (kind === "view") {
      CaelUI.openMenuPopover({
        kind,
        anchorId,
        ariaLabel: tStr("caelcsv.menu.view_aria", "View menu"),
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
    delimLabel.textContent = tStr("caelcsv.toolbar.delim_label", "Delim");

    const delimSelect = document.createElement("select");
    delimSelect.id = "sel-delimiter";
    delimSelect.className = "tb-select";
    delimSelect.title = tStr("caelcsv.menu.delimiter", "Delimiter");
    delimSelect.setAttribute("aria-label", tStr("caelcsv.menu.delimiter", "Delimiter"));
    [
      ["auto", tStr("caelcsv.menu.delim_auto", "Auto")],
      [",", tStr("caelcsv.menu.delim_comma", "Comma (,)")],
      ["tab", tStr("caelcsv.menu.delim_tab", "Tab (\\t)")],
      [";", tStr("caelcsv.menu.delim_semicolon", "Semicolon (;)")],
      ["|", tStr("caelcsv.menu.delim_pipe", "Pipe (|)")],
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
      label: tStr("caelcsv.toolbar.header", "Header"),
      title: tStr("caelcsv.toolbar.header_title", "Toggle first row as header"),
      ariaLabel: tStr("caelcsv.menu.first_row_header", "First Row is Header"),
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
        {
          id: "file",
          kind: "file",
          label: tStr("caelcsv.menu.file", "File"),
          title: tStr("caelcsv.menu.file_aria", "File menu"),
        },
        {
          id: "edit",
          kind: "edit",
          label: tStr("caelcsv.menu.edit", "Edit"),
          title: tStr("caelcsv.menu.edit_aria", "Edit menu"),
        },
        {
          id: "view",
          kind: "view",
          label: tStr("caelcsv.menu.view", "View"),
          title: tStr("caelcsv.menu.view_aria", "View menu"),
        },
      ],
      onOpenMenu: openToolbarMenu,
      onCommands: () => openPalette(),
      onAbout: () => openAbout(),
      quickActions: [
        {
          id: "btn-save",
          label: state.dirty
            ? tStr("caelcsv.toolbar.save_dirty", "● Save")
            : tStr("caelcsv.toolbar.save", "Save"),
          extraClass: state.dirty ? "tb-save-dirty" : "",
          title: tStr("caelcsv.toolbar.save_title", "Save (Ctrl+S)"),
          ariaLabel: state.dirty
            ? tStr("caelcsv.toolbar.save_dirty_aria", "Save modified file")
            : tStr("caelcsv.toolbar.save_aria", "Save file"),
          disabled: !hasDoc || !state.editable || (!state.dirty && !state.isUntitled),
          onClick: () => triggerSave(false),
        },
        {
          id: "btn-reload",
          icon: "reload",
          title: tStr("caelcsv.toolbar.reload_title", "Reload file (Ctrl+R / F5)"),
          ariaLabel: tStr("caelcsv.toolbar.reload_aria", "Reload file"),
          disabled: !hasDoc || state.isUntitled,
          onClick: () => triggerReload(),
        },
        {
          id: "btn-profile-toggle",
          icon: "toc",
          label: tStr("caelcsv.toolbar.profile", "Profile"),
          title: tStr("caelcsv.toolbar.profile_title", "Toggle Column Profile sidebar"),
          ariaLabel: tStr("caelcsv.menu.column_profile", "Column Profile"),
          ariaExpanded: state.profileOpen,
          ariaPressed: state.profileOpen,
          active: state.profileOpen,
          disabled: !hasDoc,
          onClick: () => toggleProfilePanel(),
        },
        {
          id: "btn-filter-toggle",
          icon: "search",
          label: tStr("caelcsv.toolbar.filter", "Filter"),
          title: tStr("caelcsv.toolbar.filter_title", "Filter table (Ctrl+F)"),
          ariaLabel: tStr("caelcsv.a11y.filter_table", "Filter table"),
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
      if (filterCount) filterCount.textContent = `${formatNumber(0)} / ${formatNumber(0)}`;
      CaelUI.renderStandardStatusBar(barEl, {
        showMetrics,
        metricsText: "",
        leftItems: [],
        rightItems: [],
      });
      renderRamMetricsInto(el("sb-metrics"));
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
        text: tStr("caelcsv.status.modified", "● Modified"),
        extraClass: "sb-dirty",
        sepBefore: showMetrics,
      });
    } else if (!state.editable) {
      leftItems.push({
        id: "sb-readonly",
        text: tStr("caelcsv.status.read_only", "Read-only"),
        extraClass: "sb-readonly",
        title:
          state.readOnlyReason ||
          tStr("caelcsv.status.read_only_title", "Opened in read-only fast mode"),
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
        text: localizedDelimiterLabel(sum.delimiter_label),
        sepBefore: true,
      });
    }

    const warnings = [];
    if (diag.invalid_utf8_bytes_replaced > 0) {
      warnings.push(
        tStr("caelcsv.status.warn_invalid_utf8", "{count} invalid UTF-8", {
          count: formatNumber(diag.invalid_utf8_bytes_replaced),
        }),
      );
    }
    if (diag.unclosed_quote_recovered) {
      warnings.push(tStr("caelcsv.status.warn_unclosed_quote", "unclosed quote"));
    }
    if (diag.ragged_row_count > 0) {
      warnings.push(
        tStr("caelcsv.status.warn_ragged", "{count} ragged", {
          count: formatNumber(diag.ragged_row_count),
        }),
      );
    }
    if (diag.had_bidi_controls) {
      warnings.push(tStr("caelcsv.status.warn_bidi", "BiDi chars"));
    }
    if (diag.column_limit_hit) {
      warnings.push(tStr("caelcsv.status.warn_col_limit", "col limit hit"));
    }
    if (diag.field_truncated) {
      warnings.push(tStr("caelcsv.status.warn_field_truncated", "field truncated"));
    }

    if (warnings.length > 0) {
      leftItems.push({
        id: "sb-warnings",
        text: `⚠ ${warnings.join(", ")}`,
        extraClass: "sb-warning",
        sepBefore: true,
      });
    }

    const colPart = tStr("caelcsv.count.cols_short", "{count} cols", {
      count: Number(sum.col_count) || 0,
    });
    const sizeBdi = createLtrBdi(formatBytes(sum.file_size || 0));
    const summarySpan = document.createElement("span");
    summarySpan.id = "sb-summary";
    summarySpan.className = "sb-item sb-mono";
    summarySpan.title = sum.display_path || sum.path || "";

    if (state.totalView !== total) {
      appendTemplateWithNodes(
        summarySpan,
        tStr("caelcsv.status.summary_filtered", "{filtered} / {total} · {cols} · {size}"),
        {
          filtered: formatNumber(state.totalView),
          total: formatNumber(total),
          cols: colPart,
          size: sizeBdi,
        },
      );
    } else {
      appendTemplateWithNodes(
        summarySpan,
        tStr("caelcsv.status.summary", "{rows} · {cols} · {size}"),
        {
          rows: tStr("caelcsv.count.rows", "{count} rows", { count: Number(total) || 0 }),
          cols: colPart,
          size: sizeBdi,
        },
      );
    }

    const rightItems = [summarySpan];

    CaelUI.renderStandardStatusBar(barEl, {
      showMetrics,
      metricsText: "",
      leftItems,
      rightItems,
    });
    renderRamMetricsInto(el("sb-metrics"));
  }

  function populateFilterColumns() {
    const sel = el("filter-col");
    if (!sel || !state.summary) return;
    const prev = sel.value;
    sel.textContent = "";
    const allOpt = document.createElement("option");
    allOpt.value = "all";
    allOpt.textContent = tStr("caelcsv.filter.all_columns", "All columns");
    sel.appendChild(allOpt);

    const headers = state.summary.display_headers || state.summary.headers || [];
    headers.forEach((h, idx) => {
      const opt = document.createElement("option");
      opt.value = String(idx);
      const colName = String(
        h || tStr("caelcsv.table.column_n", "Column {index}", { index: formatNumber(idx + 1) }),
      );
      opt.textContent = tStr("caelcsv.table.col_option", "{index}: {name}", {
        index: formatNumber(idx + 1),
        name: colName,
      });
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
      caption.textContent = tStr("caelcsv.table.caption", "{name} — {rows}, {columns}", {
        name: state.summary.display_name || tStr("caelcsv.a11y.table_caption_default", "CSV Table"),
        rows: tStr("caelcsv.count.rows", "{count} rows", {
          count: Number(state.totalView) || 0,
        }),
        columns: tStr("caelcsv.count.columns", "{count} columns", {
          count: Number(state.summary.col_count) || 0,
        }),
      });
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
      btn.setAttribute("aria-description", tStr("caelcsv.a11y.sortable", "Sortable"));

      const labelText = String(
        headers[c] ||
          tStr("caelcsv.table.column_n", "Column {index}", { index: formatNumber(c + 1) }),
      );
      const labelSpan = document.createElement("span");
      labelSpan.className = "csv-th-label";
      labelSpan.textContent = labelText;
      btn.title = tStr("caelcsv.table.header_resize_title", "{name} (Alt+←/→ to resize)", {
        name: labelText,
      });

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
      resizer.setAttribute(
        "aria-label",
        tStr("caelcsv.a11y.resize_column", "Resize column {name}", { name: labelText }),
      );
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
    const labelText = String(
      headers[colIdx] ||
        tStr("caelcsv.table.column_n", "Column {index}", { index: formatNumber(colIdx + 1) }),
    );
    const isRightAligned = state.rightAlignedCols.has(colIdx);
    CaelUI.openMenuPopover({
      kind: `col_${colIdx}`,
      anchorId,
      ariaLabel: tStr("caelcsv.a11y.column_menu", "Column {name} menu", { name: labelText }),
      focusFirst: true,
      items: [
        {
          label: tStr("caelcsv.menu.sort_toggle", "Sort / Toggle Sort"),
          onClick: () => toggleSort(colIdx, labelText),
        },
        {
          label: tStr("caelcsv.menu.autofit_col_width", "Auto-fit Column Width"),
          onClick: () => autoFitColumn(colIdx),
        },
        {
          label: tStr("caelcsv.menu.reset_col_widths", "Reset All Column Widths"),
          onClick: () => resetAllColumnWidths(),
        },
        {
          label: tStr("caelcsv.menu.align_right_numeric", "Align Right (Numeric)"),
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
          label: tStr("caelcsv.menu.insert_col_left", "Insert Column Left"),
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("left", colIdx),
        },
        {
          label: tStr("caelcsv.menu.insert_col_right", "Insert Column Right"),
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("right", colIdx),
        },
        {
          label: tStr("caelcsv.menu.rename_col", "Rename Column…"),
          disabled: !canRename,
          onClick: () => openRenameColumnModal(colIdx),
        },
        {
          label: tStr("caelcsv.menu.delete_col", "Delete Column"),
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
      ariaLabel: tStr("caelcsv.a11y.cell_actions_menu", "Cell actions menu"),
      focusFirst: true,
      items: [
        {
          label: tStr("caelcsv.menu.edit_cell", "Edit Cell"),
          shortcut: "F2",
          disabled: !canEdit,
          onClick: () => startCellEdit(viewRow, colIdx),
        },
        { type: "divider" },
        {
          label: tStr("caelcsv.menu.insert_row_above", "Insert Row Above"),
          disabled: !canEdit,
          onClick: () => triggerInsertRow("above", viewRow),
        },
        {
          label: tStr("caelcsv.menu.insert_row_below", "Insert Row Below"),
          disabled: !canEdit,
          onClick: () => triggerInsertRow("below", viewRow),
        },
        {
          label: tStr("caelcsv.menu.delete_row", "Delete Row"),
          disabled: !canEdit,
          onClick: () => triggerDeleteRow(viewRow),
        },
        { type: "divider" },
        {
          label: tStr("caelcsv.menu.insert_col_left", "Insert Column Left"),
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("left", colIdx),
        },
        {
          label: tStr("caelcsv.menu.insert_col_right", "Insert Column Right"),
          disabled: !canEdit,
          onClick: () => triggerInsertColumn("right", colIdx),
        },
        {
          label: tStr("caelcsv.menu.delete_col", "Delete Column"),
          disabled: !canDelCol,
          onClick: () => triggerDeleteColumn(colIdx),
        },
        { type: "divider" },
        ...(isMultiCellSelection()
          ? [
              {
                label: tStr("caelcsv.menu.copy_range_tsv_safe", "Copy Range (TSV Safe)"),
                shortcut: "Ctrl+C",
                onClick: () => triggerCopyRange(true, "tsv"),
              },
              {
                label: tStr("caelcsv.menu.copy_range_tsv_raw", "Copy Range (TSV Raw)"),
                onClick: () => triggerCopyRange(false, "tsv"),
              },
              {
                label: tStr("caelcsv.menu.copy_range_csv_safe", "Copy Range (CSV Safe)"),
                onClick: () => triggerCopyRange(true, "csv"),
              },
              {
                label: tStr("caelcsv.menu.clear_selected_cells", "Clear Selected Cells"),
                shortcut: "Delete",
                disabled: !canEdit,
                onClick: () => triggerClearRange(),
              },
            ]
          : [
              {
                label: tStr("caelcsv.menu.copy_cell_safe", "Copy Cell (Safe)"),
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
                label: tStr("caelcsv.menu.copy_cell_raw", "Copy Cell (Raw)"),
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
          label: tStr("caelcsv.menu.copy_row_csv_safe", "Copy Row (CSV Safe)"),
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
      CaelUI.announce(
        tStr("caelcsv.table.sort_cleared", "Cleared sort on {column}", { column: labelText }),
      );
    } else {
      CaelUI.announce(
        tStr("caelcsv.table.sorted_announce", "Sorted by {column}, {direction}", {
          column: labelText,
          direction: state.sortDesc
            ? tStr("caelcsv.table.sort_desc", "descending")
            : tStr("caelcsv.table.sort_asc", "ascending"),
        }),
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

  function updateFormulaBadge(val) {
    const badge = el("inspector-formula-badge");
    if (!badge) return;
    if (isFormulaInjectionRisk(val)) {
      badge.textContent = tStr(
        "caelcsv.inspector.formula_badge",
        "⚠ Formula trigger (neutralized on Safe Copy/Export)",
      );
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
      if (coordEl) coordEl.textContent = tStr("caelcsv.inspector.no_cell", "No cell selected");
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
    const rawColHeader = headers[state.selectedCol];
    const hasRawColHeader = Boolean(rawColHeader);
    const colName = String(
      rawColHeader ||
        tStr("caelcsv.table.column_n", "Column {index}", {
          index: formatNumber(state.selectedCol + 1),
        }),
    );
    const rowNum = rowEntry ? rowEntry.num : state.selectedRow + 1;
    const cellVal =
      rowEntry && Array.isArray(rowEntry.cells)
        ? String(rowEntry.cells[state.selectedCol] ?? "")
        : "";

    if (coordEl) {
      coordEl.textContent = "";
      const coordSpan = document.createElement("span");
      appendTemplateWithNodes(coordSpan, tStr("caelcsv.inspector.coord", "Row {row} · {column}"), {
        row: formatNumber(rowNum),
        column: hasRawColHeader ? createLtrBdi(colName) : colName,
      });
      const bounds = getSelectionBounds();
      if (bounds && (bounds.r1 > bounds.r0 || bounds.c1 > bounds.c0)) {
        const rSpan = bounds.r1 - bounds.r0 + 1;
        const cSpan = bounds.c1 - bounds.c0 + 1;
        appendTemplateWithNodes(
          coordEl,
          tStr("caelcsv.inspector.coord_range", "{rows}×{cols} cells · {coord}"),
          {
            rows: formatNumber(rSpan),
            cols: formatNumber(cSpan),
            coord: coordSpan,
          },
        );
      } else {
        coordEl.appendChild(coordSpan);
      }
    }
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
    editor.setAttribute(
      "aria-label",
      tStr("caelcsv.a11y.editing_cell", "Editing row {row}, column {col}", {
        row: formatNumber(entry.num),
        col: formatNumber(colIdx + 1),
      }),
    );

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
      CaelUI.showToast(
        tStr("caelcsv.toast.cell_size_limit", "Cell value exceeds maximum editable size (200 KB)."),
      );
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
        ? tStr("caelcsv.table.empty_filter", "No rows match the current filter.")
        : tStr("caelcsv.table.empty_file", "This file contains no data rows.");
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
      p.textContent = tStr("caelcsv.profile.empty", "No columns to profile.");
      body.appendChild(p);
      return;
    }

    if (profile.profile_truncated) {
      const note = document.createElement("div");
      note.className = "profile-note";
      note.textContent = tStr(
        "caelcsv.profile.truncated",
        "Showing first {shown} of {total} columns.",
        {
          shown: formatNumber(profile.columns.length),
          total: formatNumber(profile.col_count),
        },
      );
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

      const rawColName =
        col.name ||
        tStr("caelcsv.table.column_n", "Column {index}", { index: formatNumber(col.index + 1) });
      const name = col.name
        ? createLtrBdi(rawColName, "profile-col-name")
        : document.createElement("span");
      if (!col.name) {
        name.className = "profile-col-name";
        name.textContent = rawColName;
      }
      name.title = rawColName;

      const badge = document.createElement("span");
      badge.className = "profile-type-badge";
      badge.textContent = profileTypeLabel(col.inferred_type);

      head.appendChild(name);
      head.appendChild(badge);
      card.appendChild(head);

      const grid = document.createElement("div");
      grid.className = "profile-stats-grid";
      const distinctSpan = document.createElement("span");
      distinctSpan.className = "profile-stat-val";
      const distinctCountText = formatNumber(col.distinct_count);
      if (col.is_capped) {
        const distinctTpl = tStr("caelcsv.profile.distinct_capped", "{count}+ (cap)");
        if (distinctTpl.includes("{count}+")) {
          appendTemplateWithNodes(
            distinctSpan,
            distinctTpl.replaceAll("{count}+", "{__cael_count_plus__}"),
            { __cael_count_plus__: createLtrBdi(`${distinctCountText}+`) },
          );
        } else {
          appendTemplateWithNodes(distinctSpan, distinctTpl, {
            count: createLtrBdi(distinctCountText),
          });
        }
      } else {
        distinctSpan.textContent = distinctCountText;
      }
      const stats = [
        [tStr("caelcsv.profile.stat_non_empty", "Non-empty"), formatNumber(col.non_empty)],
        [tStr("caelcsv.profile.stat_empty", "Empty"), formatNumber(col.null_count)],
        [tStr("caelcsv.profile.stat_distinct", "Distinct"), distinctSpan],
      ];
      if (typeof col.min === "number" && Number.isFinite(col.min)) {
        stats.push([tStr("caelcsv.profile.stat_min", "Min"), formatNumber(col.min), true]);
      }
      if (typeof col.max === "number" && Number.isFinite(col.max)) {
        stats.push([tStr("caelcsv.profile.stat_max", "Max"), formatNumber(col.max), true]);
      }
      if (typeof col.mean === "number" && Number.isFinite(col.mean)) {
        stats.push([
          tStr("caelcsv.profile.stat_mean", "Mean"),
          formatNumber(col.mean, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
          true,
        ]);
      }
      stats.forEach(([label, val, isolateLtr]) => {
        const div = document.createElement("div");
        const k = document.createElement("span");
        k.textContent = `${label}: `;
        let v;
        if (val instanceof Node) {
          v = val;
        } else if (isolateLtr) {
          v = createLtrBdi(val, "profile-stat-val");
        } else {
          v = document.createElement("span");
          v.className = "profile-stat-val";
          v.textContent = val;
        }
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
          const valSpan =
            tv.value === ""
              ? document.createElement("span")
              : createLtrBdi(tv.value, "profile-top-val");
          if (tv.value === "") {
            valSpan.className = "profile-top-val";
            valSpan.textContent = tStr("caelcsv.profile.top_empty", "(empty)");
          }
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
        body.textContent = tStr("caelcsv.profile.computing", "Computing column profiles…");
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
    const okMsg = toastMsg || tStr("caelcsv.toast.copied", "Copied.");
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(text).then(
        () => CaelUI.showToast(okMsg),
        () => fallbackCopy(text, okMsg),
      );
    } else {
      fallbackCopy(text, okMsg);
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
      CaelUI.showToast(toastMsg || tStr("caelcsv.toast.copied", "Copied."));
    } catch (_err) {
      CaelUI.showToast(tStr("caelcsv.toast.copy_failed", "Copy failed."));
    }
    ta.remove();
  }

  function openPreferences(activeTab, preserveFocus) {
    const i18nPayload =
      (I18n && typeof I18n.getPayload === "function" ? I18n.getPayload() : null) || BOOT.i18n || {};

    const makeHeading = (text) => {
      const h = document.createElement("h3");
      h.className = "prefs-section-title";
      h.textContent = text;
      return h;
    };

    const makeCheckboxRow = (id, checked, labelText, onChange) => {
      const lbl = document.createElement("label");
      lbl.className = "pop-check";
      const cb = document.createElement("input");
      cb.id = id;
      cb.type = "checkbox";
      cb.checked = Boolean(checked);
      cb.addEventListener("change", onChange);
      const span = document.createElement("span");
      span.textContent = labelText;
      lbl.appendChild(cb);
      lbl.appendChild(span);
      return lbl;
    };

    CaelUI.openPrefsModal({
      title: tStr("common.prefs.title", "Preferences"),
      activeTab: typeof activeTab === "string" ? activeTab : undefined,
      preserveFocus: typeof preserveFocus === "boolean" ? preserveFocus : false,
      categories: [
        {
          id: "appearance",
          label: tStr("caelcsv.prefs.appearance", "Appearance"),
          render: (panel, ctx) => {
            panel.textContent = "";
            panel.appendChild(
              makeHeading(tStr("caelcsv.prefs.theme_contrast", "Theme & Contrast")),
            );

            const modeRow = document.createElement("div");
            modeRow.className = "prefs-row";
            const modeLabel = document.createElement("div");
            modeLabel.className = "prefs-row-label";
            modeLabel.textContent = tStr("caelcsv.prefs.theme_mode", "Theme Mode");
            const seg = document.createElement("div");
            seg.className = "seg-group three";
            seg.setAttribute("role", "group");
            seg.setAttribute("aria-label", tStr("caelcsv.prefs.theme_mode", "Theme Mode"));
            ["system", "light", "dark"].forEach((mode) => {
              const btn = document.createElement("button");
              btn.type = "button";
              btn.className = "seg-btn";
              if (state.config.themeMode === mode) {
                btn.classList.add("active", "cael-active");
              }
              btn.setAttribute("data-pref-mode", mode);
              btn.textContent = themeModeLabel(mode);
              btn.addEventListener("click", () => {
                state.config.themeMode = mode;
                ipcSend("set_config", { key: "themeMode", value: mode });
                ctx.rerender();
              });
              seg.appendChild(btn);
            });
            modeRow.appendChild(modeLabel);
            modeRow.appendChild(seg);
            panel.appendChild(modeRow);

            const themeRow = document.createElement("div");
            themeRow.className = "prefs-row";
            const themeLabel = document.createElement("label");
            themeLabel.className = "prefs-row-label";
            themeLabel.setAttribute("for", "pref-color-theme");
            themeLabel.textContent = tStr("caelcsv.prefs.color_theme", "Color Theme");
            const themeSel = document.createElement("select");
            themeSel.className = "pop-select";
            themeSel.id = "pref-color-theme";
            CaelUI.orderThemes(state.themes).forEach((theme) => {
              const opt = document.createElement("option");
              opt.value = theme.id;
              const label = CaelUI.themeDisplayName(theme);
              opt.textContent = theme.is_user
                ? tStr("caelcsv.prefs.theme_custom_suffix", "{name} (Custom)", { name: label })
                : label;
              themeSel.appendChild(opt);
            });
            themeSel.value = state.config.colorTheme || "default";
            themeSel.addEventListener("change", (e) => {
              const val = e.target.value;
              state.config.colorTheme = val;
              ipcSend("set_config", { key: "colorTheme", value: val });
            });
            themeRow.appendChild(themeLabel);
            themeRow.appendChild(themeSel);
            panel.appendChild(themeRow);

            state.activeAccentPrefsApi = CaelUI.buildAccentPrefsSection({
              accentLight: state.config.accentLight || "default",
              accentDark: state.config.accentDark || "default",
              effectiveTheme:
                document.documentElement.getAttribute("data-theme") === "dark" ? "dark" : "light",
              onChange: (mode, value) => {
                const key = mode === "dark" ? "accentDark" : "accentLight";
                state.config[key] = value;
                ipcSend("set_config", { key, value });
              },
            });
            panel.appendChild(state.activeAccentPrefsApi.element);

            state.activeThemeActionsApi = CaelUI.buildThemeActionsSection({
              deferReloadStatus: true,
              warnings: state.themeWarnings,
              onOpenFolder: () => ipcSend("open_themes_folder", {}),
              onExportCurrent: () => ipcSend("export_theme", {}),
              onReload: () => ipcSend("reload_themes", {}),
            });
            panel.appendChild(state.activeThemeActionsApi.element);

            const checksRow = document.createElement("div");
            checksRow.className = "prefs-row";
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-boost-contrast",
                state.config.boostContrast,
                tStr("caelcsv.prefs.boost_contrast", "Boost UI contrast (WCAG 2.1 AA)"),
                (e) => {
                  state.config.boostContrast = e.target.checked;
                  ipcSend("set_config", { key: "boostContrast", value: e.target.checked });
                },
              ),
            );
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-backdrop-blur",
                state.config.backdropBlur,
                tStr("caelcsv.prefs.backdrop_blur", "Modal backdrop blur"),
                (e) => {
                  state.config.backdropBlur = e.target.checked;
                  ipcSend("set_config", { key: "backdropBlur", value: e.target.checked });
                },
              ),
            );
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-titlebar-color",
                state.config.matchTitlebarColor,
                tStr("caelcsv.prefs.match_titlebar", "Match window titlebar to theme"),
                (e) => {
                  state.config.matchTitlebarColor = e.target.checked;
                  ipcSend("set_config", { key: "matchTitlebarColor", value: e.target.checked });
                },
              ),
            );
            panel.appendChild(checksRow);

            const zoomRow = document.createElement("div");
            zoomRow.className = "prefs-row";
            const zoomLabel = document.createElement("div");
            zoomLabel.className = "prefs-row-label";
            zoomLabel.textContent = tStr("caelcsv.prefs.table_font_scale", "Table font scale");
            const zoomActions = document.createElement("div");
            zoomActions.className = "prefs-actions-row";

            const zoomOutBtn = document.createElement("button");
            zoomOutBtn.className = "about-btn";
            zoomOutBtn.id = "pref-zoom-out";
            zoomOutBtn.type = "button";
            zoomOutBtn.textContent = "−";

            const zoomVal = document.createElement("span");
            zoomVal.id = "pref-zoom-val";
            zoomVal.className = "sb-mono";
            zoomVal.textContent = formatPercent(getZoomPercent() / 100, {
              maximumFractionDigits: 0,
            });

            const zoomInBtn = document.createElement("button");
            zoomInBtn.className = "about-btn";
            zoomInBtn.id = "pref-zoom-in";
            zoomInBtn.type = "button";
            zoomInBtn.textContent = "+";

            const zoomResetBtn = document.createElement("button");
            zoomResetBtn.className = "about-btn";
            zoomResetBtn.id = "pref-zoom-reset";
            zoomResetBtn.type = "button";
            zoomResetBtn.textContent = tStr("caelcsv.prefs.reset", "Reset");

            const setZoom = (next) => {
              setZoomPercent(next);
              zoomVal.textContent = formatPercent(getZoomPercent() / 100, {
                maximumFractionDigits: 0,
              });
            };
            zoomOutBtn.addEventListener("click", () => setZoom(getZoomPercent() - 10));
            zoomInBtn.addEventListener("click", () => setZoom(getZoomPercent() + 10));
            zoomResetBtn.addEventListener("click", () => setZoom(100));

            zoomActions.appendChild(zoomOutBtn);
            zoomActions.appendChild(zoomVal);
            zoomActions.appendChild(zoomInBtn);
            zoomActions.appendChild(zoomResetBtn);
            zoomRow.appendChild(zoomLabel);
            zoomRow.appendChild(zoomActions);
            panel.appendChild(zoomRow);

            if (!state.systemFonts && !state.loadingSystemFonts) {
              state.loadingSystemFonts = true;
              ipcSend("list_fonts", {});
            }
            state.activeFontPrefsApi = CaelUI.buildFontPrefsSection({
              uiFont: state.config.uiFont || "default",
              monoFont: state.config.monoFont || "default",
              systemFonts: state.systemFonts,
              userFonts: state.userFonts,
              loadingSystemFonts: state.loadingSystemFonts,
              onUiFontChange: (value) => ipcSend("set_config", { key: "uiFont", value }),
              onMonoFontChange: (value) => ipcSend("set_config", { key: "monoFont", value }),
              onOpenFontsFolder: () => ipcSend("open_fonts_folder", {}),
              onReloadFonts: () => ipcSend("reload_fonts", {}),
            });
            panel.appendChild(state.activeFontPrefsApi.element);
          },
        },
        CaelUI.buildLanguagePrefsCategory({
          configLanguage: i18nPayload.config_language,
          activeLocale: i18nPayload.active_locale,
          systemLocale: i18nPayload.system_locale,
          availableLocales: i18nPayload.available_locales,
          localesDirDisplay: i18nPayload.locales_dir_display,
          sharedLocalesDirDisplay: i18nPayload.shared_locales_dir_display,
          loadWarnings: i18nPayload.load_warnings,
          onChange: (language) => ipcSend("set_language", { language }),
          onReload: () => ipcSend("reload_locales"),
          onOpenFolder: () => ipcSend("open_locales_folder"),
          onExportTemplate: () => ipcSend("export_locale_template", { mode: "english" }),
          onExportCurrent: () => ipcSend("export_locale_template", { mode: "current" }),
        }),
        {
          id: "behavior",
          label: tStr("caelcsv.prefs.behavior", "Behavior"),
          render: (panel) => {
            panel.textContent = "";
            panel.appendChild(makeHeading(tStr("caelcsv.prefs.csv_defaults", "CSV Defaults")));

            const checksRow = document.createElement("div");
            checksRow.className = "prefs-row";
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-header-default",
                state.config.hasHeaderDefault,
                tStr(
                  "caelcsv.prefs.header_default",
                  "Treat first row as column headers by default",
                ),
                (e) => {
                  state.config.hasHeaderDefault = e.target.checked;
                  ipcSend("set_config", { key: "hasHeaderDefault", value: e.target.checked });
                },
              ),
            );
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-always-on-top",
                state.config.alwaysOnTop,
                tStr("caelcsv.prefs.always_on_top", "Always on top (Ctrl+Shift+P)"),
                (e) => {
                  state.config.alwaysOnTop = e.target.checked;
                  ipcSend("set_config", { key: "alwaysOnTop", value: e.target.checked });
                },
              ),
            );
            panel.appendChild(checksRow);

            const cfgRow = document.createElement("div");
            cfgRow.className = "prefs-row";
            const cfgDesc = document.createElement("div");
            cfgDesc.className = "prefs-desc";
            appendWithCodeTokens(
              cfgDesc,
              tStr(
                "caelcsv.prefs.open_config_desc",
                "Open your configuration folder for custom themes or custom.css.",
              ),
              ["custom.css"],
            );
            const cfgActions = document.createElement("div");
            cfgActions.className = "prefs-actions-row";
            const cfgBtn = document.createElement("button");
            cfgBtn.className = "about-btn";
            cfgBtn.id = "pref-open-cfg-dir";
            cfgBtn.type = "button";
            cfgBtn.textContent = tStr("caelcsv.prefs.open_config_folder", "Open Config Folder");
            cfgBtn.addEventListener("click", () => ipcSend("open_config_dir"));
            cfgActions.appendChild(cfgBtn);
            cfgRow.appendChild(cfgDesc);
            cfgRow.appendChild(cfgActions);
            panel.appendChild(cfgRow);
          },
        },
        {
          id: "performance",
          label: tStr("caelcsv.prefs.performance", "Performance"),
          render: (panel) => {
            panel.textContent = "";
            panel.appendChild(makeHeading(tStr("caelcsv.prefs.runtime", "Runtime")));

            const checksRow = document.createElement("div");
            checksRow.className = "prefs-row";
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-show-ram",
                state.config.showMemoryMetrics,
                tStr("caelcsv.prefs.show_ram", "Show RAM usage in status bar (opt-in)"),
                (e) => {
                  state.config.showMemoryMetrics = e.target.checked;
                  ipcSend("set_config", { key: "showMemoryMetrics", value: e.target.checked });
                },
              ),
            );
            checksRow.appendChild(
              makeCheckboxRow(
                "pref-gpu-accel",
                state.config.gpuAcceleration,
                tStr("caelcsv.prefs.gpu_accel", "Enable GPU acceleration (applies on restart)"),
                (e) => {
                  state.config.gpuAcceleration = e.target.checked;
                  ipcSend("set_config", { key: "gpuAcceleration", value: e.target.checked });
                },
              ),
            );
            panel.appendChild(checksRow);
          },
        },
        {
          id: "desktop",
          label: tStr("caelcsv.prefs.desktop", "Desktop"),
          render: (panel) => {
            panel.textContent = "";
            panel.appendChild(
              makeHeading(tStr("caelcsv.prefs.file_associations", "File Associations")),
            );

            const assocRow = document.createElement("div");
            assocRow.className = "prefs-row";
            const assocDesc = document.createElement("div");
            assocDesc.className = "prefs-desc";
            appendWithCodeTokens(
              assocDesc,
              tStr(
                "caelcsv.prefs.assoc_desc",
                "Register CaelCSV for .csv and .tsv files (per-user).",
              ),
              [".csv", ".tsv"],
            );
            const actions = document.createElement("div");
            actions.className = "prefs-actions-row";

            const regBtn = document.createElement("button");
            regBtn.className = "about-btn about-btn-primary";
            regBtn.id = "pref-reg-assoc";
            regBtn.type = "button";
            regBtn.textContent = state.isRegistered
              ? tStr("caelcsv.prefs.reregister_assoc", "Re-register Associations")
              : tStr("caelcsv.prefs.register_assoc", "Register Associations");
            regBtn.addEventListener("click", () => ipcSend("register_assoc", { register: true }));

            const unregBtn = document.createElement("button");
            unregBtn.className = "about-btn";
            unregBtn.id = "pref-unreg-assoc";
            unregBtn.type = "button";
            unregBtn.textContent = tStr("caelcsv.prefs.unregister_assoc", "Unregister");
            unregBtn.addEventListener("click", () =>
              ipcSend("register_assoc", { register: false }),
            );

            const defaultsBtn = document.createElement("button");
            defaultsBtn.className = "about-btn";
            defaultsBtn.id = "pref-default-apps";
            defaultsBtn.type = "button";
            defaultsBtn.textContent = tStr("caelcsv.prefs.default_apps", "Default Apps Settings");
            defaultsBtn.addEventListener("click", () => ipcSend("open_default_apps"));

            actions.appendChild(regBtn);
            actions.appendChild(unregBtn);
            actions.appendChild(defaultsBtn);
            assocRow.appendChild(assocDesc);
            assocRow.appendChild(actions);
            panel.appendChild(assocRow);
          },
        },
      ],
      onClose: () => {
        state.activeFontPrefsApi = null;
        state.activeThemeActionsApi = null;
        state.activeAccentPrefsApi = null;
        CaelUI.clearAccentPreviewCss?.();
      },
    });
  }

  function openAbout() {
    CaelUI.openAboutModal({
      name: BOOT.appName || "CaelCSV",
      version: BOOT.version || "0.5.0",
      description: tStr(
        "caelcsv.app.description",
        BOOT.description ||
          "Fast, offline CSV, TSV & delimited-table viewer, filterable grid, column profiler, and formula-safe exporter.",
      ),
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
    const cmdBadge = tStr("common.palette.badge_cmd", "Cmd");
    const themeBadge = tStr("caelcsv.palette.badge_theme", "Theme");
    const subEdit = tStr("caelcsv.palette.sub_edit", "Edit");
    const subLayout = tStr("caelcsv.palette.sub_layout", "Layout");
    const subAnalyzer = tStr("caelcsv.palette.sub_analyzer", "Analyzer");
    const subSafeExport = tStr("caelcsv.palette.sub_safe_export", "Safe export");
    const subCurrentFile = tStr("caelcsv.palette.sub_current_file", "Current file");
    const subHistory = tStr("caelcsv.palette.sub_history", "History");

    const commands = [
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.new_empty_csv", "New Empty CSV"),
        sub: "Ctrl+N",
        run: () => triggerNewUntitled(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.open_csv_tsv", "Open CSV / TSV File…"),
        sub: "Ctrl+O",
        run: () => {
          commitActiveEdit("none");
          ipcSend("open_dialog");
        },
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.save", "Save"),
        sub: "Ctrl+S",
        run: () => triggerSave(false),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.save_as", "Save As…"),
        sub: "Ctrl+Shift+S",
        run: () => triggerSave(true),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.undo", "Undo"),
        sub: "Ctrl+Z",
        run: () => triggerUndo(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.redo", "Redo"),
        sub: "Ctrl+Y",
        run: () => triggerRedo(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.insert_row_below", "Insert Row Below"),
        sub: subEdit,
        run: () => triggerInsertRow("below"),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_delete_selected_row", "Delete Selected Row"),
        sub: subEdit,
        run: () => triggerDeleteRow(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.insert_col_right", "Insert Column Right"),
        sub: subEdit,
        run: () => triggerInsertColumn("right"),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_rename_selected_col", "Rename Selected Column…"),
        sub: subEdit,
        run: () => openRenameColumnModal(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_delete_selected_col", "Delete Selected Column"),
        sub: subEdit,
        run: () => triggerDeleteColumn(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_reload_current", "Reload Current File"),
        sub: "Ctrl+R",
        run: () => triggerReload(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_toggle_filter", "Toggle Filter Bar"),
        sub: "Ctrl+F",
        run: () => toggleFilterBar(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.find_replace", "Find & Replace…"),
        sub: "Ctrl+H",
        run: () => toggleReplaceBar(true),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.reset_col_widths", "Reset All Column Widths"),
        sub: subLayout,
        run: () => resetAllColumnWidths(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_toggle_profile", "Toggle Column Profile"),
        sub: subAnalyzer,
        run: () => toggleProfilePanel(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.export_filtered_csv_safe", "Export Filtered CSV (Formula-Safe)…"),
        sub: subSafeExport,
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
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_always_on_top", "Toggle Always on Top"),
        sub: "Ctrl+Shift+P",
        run: () => ipcSend("toggle_always_on_top"),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_cycle_theme", "Cycle Theme Mode (System / Light / Dark)"),
        sub: "Ctrl+Shift+T",
        run: () => ipcSend("cycle_theme_mode"),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.preferences", "Preferences…"),
        sub: "Ctrl+,",
        run: () => openPreferences(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.palette.cmd_about", "About CaelCSV"),
        sub: `v${BOOT.version || "0.5.0"}`,
        run: () => openAbout(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title:
          BOOT.isWindows === false
            ? tStr("caelcsv.palette.cmd_reveal_file_manager", "Reveal File in File Manager")
            : tStr("caelcsv.palette.cmd_reveal_explorer", "Reveal File in Explorer"),
        sub: subCurrentFile,
        run: () => revealCurrentFile(),
      },
      {
        mode: "commands",
        badge: cmdBadge,
        title: tStr("caelcsv.menu.clear_recent_files", "Clear Recent Files"),
        sub: subHistory,
        run: () => ipcSend("clear_recent_files"),
      },
    ];

    CaelUI.orderThemes(state.themes).forEach((theme) => {
      const label = CaelUI.themeDisplayName(theme);
      commands.push({
        mode: "themes",
        badge: themeBadge,
        title: theme.is_user
          ? tStr("caelcsv.prefs.theme_custom_suffix", "{name} (Custom)", { name: label })
          : label,
        sub:
          theme.id === state.config.colorTheme
            ? tStr("caelcsv.palette.theme_active", "Active")
            : "",
        run: () => {
          state.config.colorTheme = theme.id;
          ipcSend("set_config", { key: "colorTheme", value: theme.id });
        },
      });
    });

    CaelUI.openCommandPalette({
      placeholder: tStr("caelcsv.palette.placeholder", "Type a command or @theme…"),
      hints: [
        { prefix: ">", label: tStr("common.palette.hint_commands", "commands") },
        { prefix: "@", label: tStr("common.palette.hint_themes", "themes") },
      ],
      getItems: () => commands,
    });
  }

  function onHostEvent(name, payload) {
    const p = payload || {};
    switch (name) {
      case "load_started": {
        hideDiagnosticBanner();
        state.busyKind = "indexing";
        state.busyName = p.display_name || "";
        state.busyLabel = "";
        setBusy(
          true,
          tStr("caelcsv.progress.indexing", "Indexing {name}…", {
            name: state.busyName || tStr("caelcsv.progress.file_fallback", "file"),
          }),
        );
        break;
      }
      case "busy": {
        if (p.busy) {
          state.busyKind = "custom";
          state.busyLabel = p.label || "";
        }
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
        state.lastProfile = null;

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
            tStr(
              "caelcsv.toast.formula_warning_edit",
              "Warning: cell starts with a formula trigger (neutralized on Safe Copy/Export).",
            ),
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
            CaelUI.announce(
              tStr(
                "caelcsv.announce.row_hidden_by_filter",
                "Edited row no longer matches active filter.",
              ),
            );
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
        state.lastProfile = p.profile;
        renderProfile(p.profile);
        break;
      }
      case "clipboard_write": {
        copyToClipboard(String(p.text ?? ""), p.toast || tStr("caelcsv.toast.copied", "Copied."));
        break;
      }
      case "config_changed": {
        const prevMetrics = Boolean(state.config.showMemoryMetrics);
        state.config = Object.assign(state.config, p);
        if (Array.isArray(p.themes)) state.themes = p.themes;
        if (Array.isArray(p.themeWarnings)) state.themeWarnings = p.themeWarnings;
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
      case "themes_reloaded": {
        if (Array.isArray(p.themes)) state.themes = p.themes;
        if (Array.isArray(p.themeWarnings)) state.themeWarnings = p.themeWarnings;
        if (typeof p.themeCss === "string") {
          const styleEl = el("cael-theme-style");
          if (styleEl) styleEl.textContent = p.themeCss;
          CaelUI.clearAccentPreviewCss?.();
        }
        const themeSel = el("pref-color-theme");
        if (themeSel) {
          const current = state.config.colorTheme || "default";
          themeSel.textContent = "";
          CaelUI.orderThemes(state.themes).forEach((theme) => {
            const opt = document.createElement("option");
            opt.value = theme.id;
            const label = CaelUI.themeDisplayName(theme);
            opt.textContent = theme.is_user
              ? tStr("caelcsv.prefs.theme_custom_suffix", "{name} (Custom)", { name: label })
              : label;
            themeSel.appendChild(opt);
          });
          themeSel.value = state.themes.some((t) => t.id === current) ? current : "default";
        }
        state.activeThemeActionsApi?.updateWarnings(
          state.themeWarnings,
          tStr("common.prefs.theme.reloaded", "Themes reloaded."),
        );
        break;
      }
      case "fonts_listed": {
        if (p && typeof p === "object") {
          state.systemFonts = p;
          state.loadingSystemFonts = false;
          state.activeFontPrefsApi?.updateLists({
            systemFonts: state.systemFonts,
            loadingSystemFonts: false,
          });
        }
        break;
      }
      case "user_fonts_updated": {
        if (p && typeof p === "object") {
          state.userFonts = p;
          CaelUI.syncUserFontFaces(state.userFonts.faces);
          state.activeFontPrefsApi?.updateLists({
            userFonts: state.userFonts,
          });
        }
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
          state.lastRamBytes = Number(p.total_bytes || 0);
          state.lastMetricsText = tStr("caelcsv.status.ram_metrics", "RAM {size}", {
            size: formatBytes(state.lastRamBytes),
          });
          const ramEl = el("sb-metrics");
          if (ramEl) {
            renderRamMetricsInto(ramEl);
          } else {
            updateStatusBar();
          }
        }
        break;
      }
      case "i18n_updated": {
        if (!p.i18n || typeof p.i18n !== "object") break;
        BOOT.i18n = p.i18n;
        if (I18n && typeof I18n.init === "function") {
          I18n.init(p.i18n);
        }
        if (state.config.showMemoryMetrics && state.lastRamBytes !== null) {
          state.lastMetricsText = tStr("caelcsv.status.ram_metrics", "RAM {size}", {
            size: formatBytes(state.lastRamBytes),
          });
        }
        refreshProgressLabel();
        renderToolbar();
        renderRecentFiles();
        renderConflictBanner();
        if (state.summary) {
          populateFilterColumns();
          renderTableHeader();
          renderVisibleRows();
        } else {
          const caption = el("table-caption");
          if (caption) {
            caption.textContent = tStr("caelcsv.a11y.table_caption_default", "CSV Table");
          }
        }
        if (state.profileOpen) {
          if (state.lastProfile && state.profileLoadedForDoc === state.docVersion) {
            renderProfile(state.lastProfile);
          } else {
            const profileBody = el("profile-body");
            if (profileBody) {
              profileBody.textContent = tStr(
                "caelcsv.profile.computing",
                "Computing column profiles…",
              );
            }
          }
        }
        updateCellInspector();
        updateStatusBar();
        const prefsModal = el("prefs-modal");
        if (prefsModal && !prefsModal.classList.contains("hidden")) {
          const activeTabBtn = prefsModal.querySelector(
            ".prefs-nav-btn[aria-current='page'], .prefs-nav-btn.active",
          );
          const activeTab = activeTabBtn?.getAttribute("data-prefs-tab") || "language";
          openPreferences(activeTab, true);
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
          title: p.title || tStr("common.dialog.notice_title", "Notice"),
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
          const matchVars = {
            row: formatNumber(p.view_row + 1),
            col: formatNumber(p.col + 1),
          };
          CaelUI.announce(
            p.wrapped
              ? tStr(
                  "caelcsv.announce.match_found_wrapped",
                  "Match at row {row}, column {col} (wrapped)",
                  matchVars,
                )
              : tStr("caelcsv.announce.match_found", "Match at row {row}, column {col}", matchVars),
          );
          if (p.wrapped) {
            CaelUI.showToast(tStr("caelcsv.toast.wrapped_match", "Wrapped around to match."));
          }
        } else {
          CaelUI.showToast(tStr("caelcsv.toast.no_matching_cells", "No matching cells found."));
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
        CaelUI.showToast(
          tStr("caelcsv.toast.paste_size_limit", "Clipboard paste is too large (max ~900 KB)."),
        );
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
  CaelUI.syncUserFontFaces(state.userFonts.faces);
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
      title: tStr("caelcsv.dialog.unable_open_title", "Unable to Open File"),
      message: String(BOOT.initialError),
    });
  }

  ipcSend("ready");
})();
