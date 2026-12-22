import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles/global.css";
import "./lib/contextMenu";
import { CMD, call } from "./lib/ipc";

/** 把前端未捕获错误写进后端运行日志（data/logs/pixmanager-*.log）。 */
function report(level: string, message: string) {
  void call(CMD.logFrontend, { level, message }).catch(() => undefined);
}

window.addEventListener("error", (event) => {
  report("error", `${event.message} @ ${event.filename}:${event.lineno}`);
});
window.addEventListener("unhandledrejection", (event) => {
  report("error", `unhandled rejection: ${String(event.reason)}`);
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
