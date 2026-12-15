import "./styles/fonts.css";
import "./styles/tokens.css";
import "./styles/base.css";

import { mount } from "svelte";
import App from "./App.svelte";
import { inShell, shellBackend, type Backend } from "./lib/shell";

let backend: Backend = shellBackend;
let view: "main" | "details" = "main";

// In a plain browser during development, the design preview stands in for
// Backpack (`?state=…&view=details`). It is never part of a release build.
if (import.meta.env.DEV && !inShell) {
  const preview = await import("./preview");
  const initial = preview.initialPreview(location.search);
  backend = preview.previewBackend(initial.snapshot);
  view = initial.view;
}

const [snapshot, details] = await Promise.all([backend.status(), backend.details()]);

const target = document.getElementById("app");
if (!target) throw new Error("Missing #app element");

mount(App, {
  target,
  props: { backend, initialSnapshot: snapshot, initialDetails: details, initialView: view },
});
