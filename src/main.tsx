import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
// Before App, so that feature styles win over the shared ones.
import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/components.css";
import { App } from "./App";
import { applyStoredTheme, boot } from "./lib/app";

applyStoredTheme();
void boot();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
