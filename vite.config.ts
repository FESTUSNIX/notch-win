import { defineConfig } from "vite";
import { resolve } from "path";

// Tauri drives the dev server; the fixed port is what `devUrl` points at.
export default defineConfig({
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: {
    target: "chrome110",
    minify: "esbuild",
    sourcemap: false,
    rollupOptions: {
      /* Three pages: the usage notch, the island, and the settings window.
         ⚠️ `task-editor.html` IS the settings window — the filename is what
         Rust opens and what the smoke test drives, so it kept its name when
         the page stopped being a task editor. `settings.html` was a FOURTH
         place to change a setting and is gone. */
      input: {
        notch: resolve(__dirname, "index.html"),
        tasks: resolve(__dirname, "tasks.html"),
        taskEditor: resolve(__dirname, "task-editor.html"),
        // One window per pinned note, all the same page with a different `?id`.
        note: resolve(__dirname, "note.html"),
        // The ring around the pointer, on one global key.
        ring: resolve(__dirname, "ring.html"),
        // What you are dragging, and where it can go, over the whole screen.
        dragzone: resolve(__dirname, "dragzone.html"),
        // The player, full screen — see ambient.rs.
        ambient: resolve(__dirname, "ambient.html"),
        // The dim over a locked site in front — see curtain.rs.
        curtain: resolve(__dirname, "curtain.html"),
        keeper: resolve(__dirname, "keeper.html"),
        // The cover at his bedtime — see bedtime.rs.
        bedtime: resolve(__dirname, "bedtime.html"),
        // The morning screen: good morning, and an agent before breakfast — see morning.rs.
        morning: resolve(__dirname, "morning.html"),
        // Her reactions, over the whole screen — see gabi.rs.
        fun: resolve(__dirname, "fun.html"),
      },
    },
  },
});
