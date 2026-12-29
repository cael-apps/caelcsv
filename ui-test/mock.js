(() => {
  "use strict";

  const ALL_LOCALES = window.__MOCK_LOCALES || {};
  const THEMES = Array.isArray(window.__MOCK_THEMES) ? window.__MOCK_THEMES : [];
  const FIXTURE = window.__MOCK_FIXTURE || {};

  const M = {
    calls: [],
    docVersion: 1,
    viewIndices: (FIXTURE.rows || []).map((_, i) => i),
    config: {
      themeMode: "system",
      colorTheme: "default",
      accentLight: "default",
      accentDark: "default",
      uiFont: "default",
      monoFont: "default",
      boostContrast: false,
      backdropBlur: false,
      micaBackdrop: false,
      matchTitlebarColor: true,
      gpuAcceleration: false,
      alwaysOnTop: false,
      showMemoryMetrics: false,
      hasHeaderDefault: true,
      zoomPercent: 100,
      language: "system",
    },
    themes: THEMES.map((t) => ({ id: t.id, name: t.name, is_user: Boolean(t.is_user) })),
    themeWarnings: [],
    systemFonts: { all: ["Arial", "Georgia", "Segoe UI"], monospace: ["Consolas", "Courier New"] },
    userFonts: { generation: 1, families: [], faces: [], warnings: [] },
    systemDark: false,
  };
  window.__MOCK = M;

  function emit(name, payload) {
    setTimeout(() => {
      if (typeof window.__CAEL_CSV_ON__ === "function") {
        window.__CAEL_CSV_ON__(name, payload);
      }
    }, 0);
  }

  function themeCssFor(id) {
    const found = THEMES.find((t) => t.id === id) || THEMES[0];
    return found && typeof found.css === "string" ? found.css : "";
  }

  function styleCssFor(id) {
    let css = themeCssFor(id);
    const accentCss = window.CaelUI?.renderAccentOverrideCss?.(
      M.config.accentLight,
      M.config.accentDark,
    );
    if (accentCss) {
      css += `\n/* accent overrides */\n${accentCss}`;
    }
    return css;
  }

  function effectiveTheme() {
    if (M.config.themeMode === "dark") return "dark";
    if (M.config.themeMode === "light") return "light";
    return M.systemDark ? "dark" : "light";
  }

  function emitConfig() {
    emit("config_changed", {
      ...M.config,
      effectiveTheme: effectiveTheme(),
      themeCss: styleCssFor(M.config.colorTheme),
      isRegistered: false,
      themes: M.themes.map((t) => ({ ...t })),
      themeWarnings: M.themeWarnings.map((w) => ({ ...w })),
    });
  }

  function localePayloadFor(lang) {
    const code = !lang || lang === "system" ? "en-US" : lang;
    const base = ALL_LOCALES[code] || ALL_LOCALES["en-US"];
    if (!base) return null;
    return { ...base, config_language: lang || "system" };
  }

  M.loadDocument = () => {
    M.viewIndices = (FIXTURE.rows || []).map((_, i) => i);
    emit("doc_loaded", {
      doc_version: M.docVersion,
      query_id: 0,
      delimiter_override: ",",
      summary: FIXTURE.summary,
    });
  };
  M.emitDirect = emit;

  window.ipc = {
    postMessage: (raw) => {
      let msg = null;
      try {
        msg = JSON.parse(raw);
      } catch (_err) {
        return;
      }
      if (!msg || typeof msg.action !== "string") return;
      M.calls.push(msg);

      switch (msg.action) {
        case "request_rows": {
          const allRows = FIXTURE.rows || [];
          const indices = M.viewIndices;
          const start = Math.max(0, Number(msg.start) || 0);
          const count = Math.max(1, Number(msg.count) || 50);
          const sliceIdx = indices.slice(start, start + count);
          emit("rows_slice", {
            doc_version: msg.doc_version,
            query_id: msg.query_id,
            start,
            total_view: indices.length,
            row_nums: sliceIdx.map((i) => i + 1),
            rows: sliceIdx.map((i) => allRows[i]),
          });
          break;
        }
        case "query": {
          const allRows = FIXTURE.rows || [];
          const filter = String(msg.filter_text || "");
          const needle = msg.case_sensitive ? filter : filter.toLowerCase();
          const col = typeof msg.filter_column === "number" ? msg.filter_column : null;
          let indices = allRows.map((_, i) => i);
          if (needle) {
            indices = indices.filter((i) => {
              const row = allRows[i] || [];
              const cols = col !== null ? [row[col] || ""] : row;
              return cols.some((v) =>
                (msg.case_sensitive ? String(v) : String(v).toLowerCase()).includes(needle),
              );
            });
          }
          if (typeof msg.sort_column === "number") {
            const sc = msg.sort_column;
            const dir = msg.sort_desc ? -1 : 1;
            indices = indices.slice().sort((a, b) => {
              const va = String((allRows[a] || [])[sc] || "");
              const vb = String((allRows[b] || [])[sc] || "");
              const na = Number(va);
              const nb = Number(vb);
              if (Number.isFinite(na) && Number.isFinite(nb) && va !== "" && vb !== "") {
                return (na - nb) * dir;
              }
              return va.localeCompare(vb) * dir;
            });
          }
          M.viewIndices = indices;
          emit("query_ready", {
            doc_version: msg.doc_version,
            query_id: msg.query_id,
            filtered_count: indices.length,
            total_count: allRows.length,
            preserve_scroll: false,
            focus_view_row: 0,
            focus_col: 0,
            move_dir: null,
            row_hidden_by_filter: false,
            filter_column: col,
            sort_column: typeof msg.sort_column === "number" ? msg.sort_column : null,
            sort_desc: Boolean(msg.sort_desc),
          });
          break;
        }
        case "request_profile": {
          emit("profile_ready", {
            doc_version: msg.doc_version,
            profile_id: msg.profile_id,
            profile: FIXTURE.profile,
          });
          break;
        }
        case "set_language": {
          M.config.language = msg.language || "system";
          const i18n = localePayloadFor(M.config.language);
          emitConfig();
          if (i18n) emit("i18n_updated", { i18n });
          break;
        }
        case "set_config": {
          M.config[msg.key] = msg.value;
          emitConfig();
          break;
        }
        case "cycle_theme_mode": {
          M.config.themeMode =
            M.config.themeMode === "system"
              ? "light"
              : M.config.themeMode === "light"
                ? "dark"
                : "system";
          emitConfig();
          break;
        }
        case "reload_themes": {
          emit("themes_reloaded", {
            themes: M.themes.map((t) => ({ ...t })),
            themeWarnings: M.themeWarnings.map((w) => ({ ...w })),
            themeCss: styleCssFor(M.config.colorTheme),
          });
          break;
        }
        case "list_fonts": {
          emit("fonts_listed", M.systemFonts);
          break;
        }
        case "reload_fonts": {
          emit("user_fonts_updated", M.userFonts);
          break;
        }
        case "check_updates": {
          emit("update_result", {
            status: "up_to_date",
            message: "You are up to date (v0.5.0).",
            retry_after_secs: 30,
          });
          break;
        }
        default:
          break;
      }
    },
  };
})();
