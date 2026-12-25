import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { Workbench } from "@/components/workbench";
import { TooltipProvider } from "@/components/ui/tooltip";
import "./index.css";

const root = document.getElementById("root");

if (root) {
  createRoot(root).render(
    <StrictMode>
      <TooltipProvider delayDuration={300}>
        <Workbench />
      </TooltipProvider>
    </StrictMode>,
  );
}
