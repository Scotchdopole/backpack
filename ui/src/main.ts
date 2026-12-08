import "./styles/fonts.css";
import "./styles/tokens.css";
import "./styles/base.css";

import { mount } from "svelte";
import App from "./App.svelte";
import type { Action } from "./lib/actions";
import type { Details, StatusSnapshot } from "./lib/status";

// Until the engine is wired in (Phases 3–5) the app opens on the first setup step.
let snapshot: StatusSnapshot = {
  state: { kind: "setup", step: "chooseFolder" },
  progress: null,
  lastBackupAt: null,
  localFolder: null,
  destination: null,
};
let details: Details = { account: null, startAtLogin: false, version: "0.1.0", issues: [], recent: [] };
let view: "main" | "details" = "main";
let onAction = (_action: Action, _current: StatusSnapshot): StatusSnapshot | null => null;

if (import.meta.env.DEV) {
  const preview = await import("./preview");
  ({ snapshot, view } = preview.initialPreview(location.search));
  details = preview.previewDetails;
  onAction = (action, current) => {
    const next = preview.previewNext(current.state, action);
    return next ? preview.snapshotFor(next) : null;
  };
}

const target = document.getElementById("app");
if (!target) throw new Error("Missing #app element");

mount(App, {
  target,
  props: { initialSnapshot: snapshot, initialDetails: details, initialView: view, onAction },
});
