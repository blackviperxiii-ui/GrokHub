import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { NyxDesk } from "./NyxDesk";
import "./nyx-desk.css";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <NyxDesk />
    </StrictMode>,
  );
}
