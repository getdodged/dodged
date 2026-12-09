import { createRoot } from "react-dom/client";
import "./theme";
import "./styles.css";
import App from "./App";
import Atmosphere from "./decor/Atmosphere";

createRoot(document.getElementById("root")!).render(
  <>
    <Atmosphere />
    <App />
  </>,
);
