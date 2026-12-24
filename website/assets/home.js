// Impulse homepage: interactive signal grid canvas, Option B real-app micro-reel
// showcase with chapter bar & 3D tilt, pointer-tracking spotlight bento cards,
// before/after theme scrubber, 19-theme explorer, lightbox zoom, and OS install tabs.
(() => {
  "use strict";
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const finePointer = matchMedia("(pointer: fine)").matches;

  // ── Topbar hairline on scroll ────────────────────────────────────────
  const topbar = document.querySelector(".topbar");
  const onScrollTop = () => topbar?.classList.toggle("scrolled", scrollY > 8);
  addEventListener("scroll", onScrollTop, { passive: true });
  onScrollTop();

  // ── Staggered scroll reveals ─────────────────────────────────────────
  const reveals = [...document.querySelectorAll(".reveal")];
  if (reduced || !("IntersectionObserver" in window)) {
    reveals.forEach((el) => el.classList.add("in"));
  } else {
    const io = new IntersectionObserver((entries) => {
      entries.forEach((en) => {
        if (!en.isIntersecting) return;
        const siblings = [...en.target.parentElement.querySelectorAll(":scope > .reveal")];
        en.target.style.setProperty("--d", `${Math.max(0, siblings.indexOf(en.target)) * 0.065}s`);
        en.target.classList.add("in");
        io.unobserve(en.target);
      });
    }, { rootMargin: "0px 0px -8% 0px" });
    reveals.forEach((el) => io.observe(el));
  }

  // ── Interactive "Impulse" signal grid canvas ─────────────────────────
  let triggerPulseBurst = () => {};
  const hero = document.querySelector("[data-hero]");
  const canvas = document.querySelector(".pulses");
  if (canvas && !reduced) {
    const ctx = canvas.getContext("2d");
    const GRID = 48;
    const COLORS = ["125,207,255", "122,162,247", "187,154,247", "158,206,106", "255,158,100"];
    let activeRgb = "125,207,255";
    let pulses = [];
    let w = 0, h = 0, dpr = 1, running = false, last = 0, spawnIn = 0;
    let mouse = { x: -9999, y: -9999, active: false };

    function resize() {
      dpr = Math.min(2, devicePixelRatio || 1);
      w = canvas.clientWidth;
      h = canvas.clientHeight;
      canvas.width = w * dpr;
      canvas.height = h * dpr;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    }

    function gridOffsetX() { return (w / 2) % GRID; }

    function spawn(forcedColor) {
      const horizontal = Math.random() < 0.58;
      const offsetX = gridOffsetX();
      const speed = 170 + Math.random() * 250;
      const dir = Math.random() < 0.5 ? 1 : -1;
      const color = forcedColor || (Math.random() < 0.45 ? activeRgb : COLORS[(Math.random() * COLORS.length) | 0]);
      if (horizontal) {
        const y = GRID * (1 + ((Math.random() * Math.max(1, h / GRID - 1)) | 0));
        pulses.push({ horizontal, line: y, pos: dir > 0 ? -90 : w + 90, dir, speed, len: 85 + Math.random() * 130, color });
      } else {
        const x = offsetX + GRID * ((Math.random() * Math.max(1, w / GRID)) | 0);
        pulses.push({ horizontal, line: x, pos: dir > 0 ? -90 : h + 90, dir, speed, len: 70 + Math.random() * 110, color });
      }
    }

    // Fire a crisp 4-way signal burst from a grid intersection when switching chapters.
    triggerPulseBurst = (rgbColor) => {
      if (rgbColor) activeRgb = rgbColor;
      const offsetX = gridOffsetX();
      const cx = offsetX + Math.round((w / 2 - offsetX) / GRID) * GRID;
      const cy = Math.round(Math.min(h * 0.44, 420) / GRID) * GRID;
      for (const dir of [-1, 1]) {
        pulses.push({ horizontal: true, line: cy, pos: cx, dir, speed: 460, len: 150, color: activeRgb });
        pulses.push({ horizontal: false, line: cx, pos: cy, dir, speed: 420, len: 130, color: activeRgb });
      }
    };

    if (hero && finePointer) {
      let lastNodeKey = "";
      hero.addEventListener("pointermove", (e) => {
        const r = canvas.getBoundingClientRect();
        mouse.x = e.clientX - r.left;
        mouse.y = e.clientY - r.top;
        mouse.active = true;
        // Gently fire a micro-pulse when the pointer crosses a new grid intersection.
        const ox = gridOffsetX();
        const gx = ox + Math.round((mouse.x - ox) / GRID) * GRID;
        const gy = Math.round(mouse.y / GRID) * GRID;
        const key = `${gx}:${gy}`;
        if (key !== lastNodeKey && pulses.length < 24) {
          lastNodeKey = key;
          const horiz = Math.random() < 0.5;
          const dir = Math.random() < 0.5 ? 1 : -1;
          pulses.push({
            horizontal: horiz,
            line: horiz ? gy : gx,
            pos: horiz ? gx : gy,
            dir,
            speed: 240 + Math.random() * 140,
            len: 70 + Math.random() * 60,
            color: activeRgb,
          });
        }
      }, { passive: true });
      hero.addEventListener("pointerleave", () => { mouse.active = false; });
    }

    function frame(t) {
      if (!running) return;
      const dt = Math.min(0.05, (t - last) / 1000 || 0);
      last = t;
      spawnIn -= dt;
      if (spawnIn <= 0 && pulses.length < 18) {
        spawn();
        spawnIn = 0.2 + Math.random() * 0.35;
      }
      ctx.clearRect(0, 0, w, h);

      // Subtle cursor-reactive glowing grid intersections.
      if (mouse.active) {
        const ox = gridOffsetX();
        const radius = 190;
        const minX = Math.floor((mouse.x - radius - ox) / GRID);
        const maxX = Math.ceil((mouse.x + radius - ox) / GRID);
        const minY = Math.floor((mouse.y - radius) / GRID);
        const maxY = Math.ceil((mouse.y + radius) / GRID);
        for (let ix = minX; ix <= maxX; ix++) {
          const x = ox + ix * GRID;
          for (let iy = minY; iy <= maxY; iy++) {
            const y = iy * GRID;
            const d = Math.hypot(x - mouse.x, y - mouse.y);
            if (d >= radius) continue;
            const a = (1 - d / radius) ** 2 * 0.65;
            ctx.fillStyle = `rgba(${activeRgb},${a.toFixed(3)})`;
            ctx.beginPath();
            ctx.arc(x + 0.5, y + 0.5, 1.8, 0, Math.PI * 2);
            ctx.fill();
          }
        }
      }

      pulses = pulses.filter((p) => {
        p.pos += p.dir * p.speed * dt;
        const end = p.horizontal ? w : h;
        if (p.pos < -p.len - 120 || p.pos > end + p.len + 120) return false;
        const head = p.pos, tail = p.pos - p.dir * p.len;
        const g = p.horizontal
          ? ctx.createLinearGradient(tail, 0, head, 0)
          : ctx.createLinearGradient(0, tail, 0, head);
        g.addColorStop(0, `rgba(${p.color},0)`);
        g.addColorStop(1, `rgba(${p.color},0.92)`);
        ctx.strokeStyle = g;
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        if (p.horizontal) { ctx.moveTo(tail, p.line + 0.5); ctx.lineTo(head, p.line + 0.5); }
        else { ctx.moveTo(p.line + 0.5, tail); ctx.lineTo(p.line + 0.5, head); }
        ctx.stroke();
        ctx.fillStyle = `rgba(${p.color},1)`;
        ctx.shadowColor = `rgba(${p.color},0.9)`;
        ctx.shadowBlur = 10;
        ctx.beginPath();
        if (p.horizontal) ctx.arc(head, p.line + 0.5, 1.7, 0, Math.PI * 2);
        else ctx.arc(p.line + 0.5, head, 1.7, 0, Math.PI * 2);
        ctx.fill();
        ctx.shadowBlur = 0;
        return true;
      });
      requestAnimationFrame(frame);
    }

    const start = () => { if (!running) { running = true; last = performance.now(); requestAnimationFrame(frame); } };
    const stop = () => { running = false; };
    resize();
    addEventListener("resize", resize);
    new IntersectionObserver(([en]) => (en.isIntersecting && !document.hidden ? start() : stop())).observe(canvas);
    document.addEventListener("visibilitychange", () => (document.hidden ? stop() : start()));
  }

  // ── Hero Micro-Reel Showcase (Option B) ──────────────────────────────
  const stage = document.querySelector("[data-reel-stage]");
  const frame = document.querySelector("[data-reel-frame]");
  const video = document.querySelector("[data-reel-video]");
  const poster = document.querySelector("[data-reel-poster]");
  const viewport = video?.closest(".reel-viewport");
  const toggleBtn = document.querySelector("[data-reel-toggle]");
  const captionEl = document.querySelector("[data-reel-caption]");
  const linkEl = document.querySelector("[data-reel-link]");
  const chapters = [...document.querySelectorAll("[data-reel-chapters] .chapter")];

  if (stage && frame && video && chapters.length) {
    let activeIdx = 0;
    let userPaused = reduced;
    let inView = true;
    let rafId = 0;

    // Scroll-settle 3D perspective + subtle pointer parallax & glass sheen.
    if (!reduced) {
      let ticking = false;
      const updateTilt = () => {
        ticking = false;
        if (innerWidth < 760) {
          frame.style.removeProperty("--scroll-tilt");
          frame.style.removeProperty("--scroll-scale");
          return;
        }
        const top = stage.getBoundingClientRect().top;
        const p = Math.min(1, Math.max(0, (innerHeight - top) / (innerHeight * 0.72)));
        const e = 1 - Math.pow(1 - p, 3);
        frame.style.setProperty("--scroll-tilt", `${((1 - e) * 16).toFixed(2)}deg`);
        frame.style.setProperty("--scroll-scale", `${(0.95 + e * 0.05).toFixed(4)}`);
      };
      addEventListener("scroll", () => { if (!ticking) { ticking = true; requestAnimationFrame(updateTilt); } }, { passive: true });
      addEventListener("resize", updateTilt);
      updateTilt();

      if (finePointer) {
        let ptrRaf = 0;
        let targetRx = 0, targetRy = 0;
        frame.addEventListener("pointermove", (e) => {
          const r = frame.getBoundingClientRect();
          const nx = (e.clientX - r.left) / r.width;
          const ny = (e.clientY - r.top) / r.height;
          targetRy = (nx - 0.5) * 3.6;
          targetRx = (0.5 - ny) * 2.6;
          if (!ptrRaf) {
            ptrRaf = requestAnimationFrame(() => {
              ptrRaf = 0;
              frame.style.setProperty("--ptr-rx", `${targetRx.toFixed(2)}deg`);
              frame.style.setProperty("--ptr-ry", `${targetRy.toFixed(2)}deg`);
              frame.style.setProperty("--sx", `${(nx * 100).toFixed(1)}%`);
              frame.style.setProperty("--sy", `${(ny * 100).toFixed(1)}%`);
            });
          }
        }, { passive: true });
        frame.addEventListener("pointerleave", () => {
          frame.style.setProperty("--ptr-rx", "0deg");
          frame.style.setProperty("--ptr-ry", "0deg");
        });
      }
    }

    function setPausedUI(paused) {
      if (!toggleBtn) return;
      toggleBtn.setAttribute("aria-pressed", String(paused));
      toggleBtn.setAttribute("aria-label", paused ? "Play reel" : "Pause reel");
    }

    function updateProgress() {
      rafId = 0;
      const bar = chapters[activeIdx]?.querySelector(".chapter-bar i");
      if (bar && video.duration && isFinite(video.duration)) {
        const pct = Math.min(1, Math.max(0, video.currentTime / video.duration));
        bar.style.transform = `scaleX(${pct.toFixed(4)})`;
      }
      if (!video.paused && !video.ended && inView && !document.hidden) {
        rafId = requestAnimationFrame(updateProgress);
      }
    }

    function syncPlayback() {
      if (userPaused || !inView || document.hidden) {
        video.pause();
        if (rafId) { cancelAnimationFrame(rafId); rafId = 0; }
      } else {
        viewport?.classList.remove("is-static");
        const p = video.play();
        if (p && p.catch) p.catch(() => {});
        if (!rafId) rafId = requestAnimationFrame(updateProgress);
      }
    }

    function selectChapter(idx, { burst = true, autoplay = !userPaused } = {}) {
      activeIdx = (idx + chapters.length) % chapters.length;
      const btn = chapters[activeIdx];
      const { mp4, webm, poster: posterSrc, accent, accentRgb, caption, href, linkLabel } = btn.dataset;

      chapters.forEach((c, i) => {
        const isCurrent = i === activeIdx;
        c.classList.toggle("is-active", isCurrent);
        c.setAttribute("aria-selected", String(isCurrent));
        const bar = c.querySelector(".chapter-bar i");
        if (bar) bar.style.transform = "scaleX(0)";
      });

      if (hero && accent && accentRgb) {
        hero.style.setProperty("--reel-accent", accent);
        hero.style.setProperty("--reel-accent-rgb", accentRgb);
      }
      if (captionEl && caption) captionEl.textContent = caption;
      if (linkEl && href) {
        linkEl.href = href;
        if (linkLabel) linkEl.textContent = linkLabel;
      }
      if (burst) triggerPulseBurst(accentRgb);

      viewport?.classList.add("is-switching");
      viewport?.classList.remove("is-playing");
      if (poster && posterSrc) poster.src = posterSrc;
      video.poster = posterSrc || "";

      const sources = video.querySelectorAll("source");
      if (sources[0] && webm) sources[0].src = webm;
      if (sources[1] && mp4) sources[1].src = mp4;
      video.load();

      if (autoplay && inView && !document.hidden) {
        viewport?.classList.remove("is-static");
        const playPromise = video.play();
        if (playPromise && playPromise.catch) playPromise.catch(() => {});
      } else if (reduced && userPaused) {
        viewport?.classList.add("is-static");
      }
    }

    video.addEventListener("playing", () => {
      viewport?.classList.remove("is-switching", "is-static");
      viewport?.classList.add("is-playing");
      setPausedUI(false);
      if (!rafId) rafId = requestAnimationFrame(updateProgress);
    });
    video.addEventListener("loadeddata", () => {
      viewport?.classList.remove("is-switching");
    });
    video.addEventListener("ended", () => {
      if (!userPaused && inView && !document.hidden) {
        selectChapter(activeIdx + 1, { burst: true, autoplay: true });
      }
    });

    chapters.forEach((btn, i) => {
      btn.addEventListener("click", () => {
        if (i === activeIdx) {
          video.currentTime = 0;
          if (!userPaused) syncPlayback();
          return;
        }
        selectChapter(i, { burst: true, autoplay: !userPaused });
      });
    });

    toggleBtn?.addEventListener("click", () => {
      userPaused = !userPaused;
      setPausedUI(userPaused);
      syncPlayback();
    });

    // Keyboard shortcuts when not typing in an input (1-5 to switch chapters, Space to toggle when stage is focused/hovered).
    document.addEventListener("keydown", (e) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const tag = document.activeElement?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || document.querySelector("[data-search-backdrop][data-open]")) return;
      if (e.key >= "1" && e.key <= String(chapters.length)) {
        selectChapter(Number(e.key) - 1, { burst: true, autoplay: !userPaused });
      } else if (e.key === " " && stage.contains(document.activeElement)) {
        e.preventDefault();
        userPaused = !userPaused;
        setPausedUI(userPaused);
        syncPlayback();
      }
    });

    if ("IntersectionObserver" in window) {
      new IntersectionObserver(([en]) => {
        inView = en.isIntersecting;
        syncPlayback();
      }, { threshold: 0.15 }).observe(stage);
    }
    document.addEventListener("visibilitychange", syncPlayback);

    if (reduced) {
      viewport?.classList.add("is-static");
      setPausedUI(true);
      video.pause();
    } else {
      setPausedUI(false);
      syncPlayback();
    }
  }

  // ── Pointer-tracking Spotlight Bento Grids ───────────────────────────
  if (finePointer && !reduced) {
    document.querySelectorAll("[data-spotlight-grid]").forEach((grid) => {
      const cards = [...grid.querySelectorAll(".spotlight-card")];
      let raf = 0, lastE = null;
      grid.addEventListener("pointermove", (e) => {
        lastE = e;
        if (raf) return;
        raf = requestAnimationFrame(() => {
          raf = 0;
          for (const card of cards) {
            const r = card.getBoundingClientRect();
            card.style.setProperty("--mx", `${(lastE.clientX - r.left).toFixed(1)}px`);
            card.style.setProperty("--my", `${(lastE.clientY - r.top).toFixed(1)}px`);
            card.style.setProperty("--spot-o", "1");
          }
        });
      }, { passive: true });
      grid.addEventListener("pointerleave", () => {
        for (const card of cards) card.style.setProperty("--spot-o", "0");
      });
    });
  }

  // ── Before/After Theme Drag Scrubber ─────────────────────────────────
  const compare = document.querySelector("[data-compare]");
  const compareInput = compare?.querySelector("[data-compare-input]");
  const compareFrame = compare?.querySelector(".compare-frame");
  if (compareInput && compareFrame) {
    const syncSplit = () => compareFrame.style.setProperty("--split", `${compareInput.value}%`);
    compareInput.addEventListener("input", syncSplit);
    syncSplit();
  }

  // ── Live 19-Theme Palette Explorer ───────────────────────────────────
  const themes = Array.isArray(window.IMPULSE_THEMES) ? window.IMPULSE_THEMES : [];
  const swatchesEl = document.querySelector("[data-theme-swatches]");
  const specimen = document.querySelector("[data-theme-specimen]");
  const themesSection = document.querySelector(".themes-showcase");
  if (themes.length && swatchesEl && specimen) {
    const tsName = specimen.querySelector("[data-ts-name]");
    const tsVariant = specimen.querySelector("[data-ts-variant]");
    const tsDots = specimen.querySelector("[data-ts-dots]");

    function applySpecimen(t) {
      specimen.style.setProperty("--ts-bg", t.bg);
      specimen.style.setProperty("--ts-surface", t.surface);
      specimen.style.setProperty("--ts-fg", t.fg);
      specimen.style.setProperty("--ts-accent", t.accent);
      specimen.style.setProperty("--ts-kw", t.magenta);
      specimen.style.setProperty("--ts-fn", t.blue);
      specimen.style.setProperty("--ts-ty", t.yellow);
      specimen.style.setProperty("--ts-str", t.green);
      specimen.style.setProperty("--ts-num", t.orange);
      specimen.style.setProperty("--ts-cm", t.variant === "light" ? "#6c7689" : "#6c7896");
      if (tsName) tsName.textContent = t.name;
      if (tsVariant) tsVariant.textContent = t.variant;
      if (tsDots) {
        tsDots.innerHTML = [t.red, t.orange, t.yellow, t.green, t.accent, t.blue, t.magenta]
          .map((c) => `<i style="background:${c}"></i>`)
          .join("");
      }
      if (themesSection) themesSection.style.setProperty("--th-glow", `${t.accent}33`);
      swatchesEl.querySelectorAll(".swatch-btn").forEach((b) => {
        b.setAttribute("aria-checked", String(b.dataset.themeId === t.id));
      });
    }

    swatchesEl.innerHTML = themes.map((t) => `
      <button type="button" class="swatch-btn" role="radio" aria-checked="false" data-theme-id="${t.id}">
        <span class="swatch-chip" style="background:${t.bg}" aria-hidden="true">
          <i style="background:${t.accent}"></i>
          <i style="background:${t.magenta}"></i>
          <i style="background:${t.green}"></i>
        </span>
        <span>${t.name}</span>
      </button>
    `).join("");

    swatchesEl.addEventListener("click", (e) => {
      const btn = e.target.closest(".swatch-btn");
      if (!btn) return;
      const found = themes.find((t) => t.id === btn.dataset.themeId);
      if (found) applySpecimen(found);
    });

    const initial = themes.find((t) => t.id === "nord") || themes[0];
    if (initial) applySpecimen(initial);
  }

  // ── Screenshot Lightbox Zoom on Homepage ─────────────────────────────
  const lightbox = document.querySelector("[data-lightbox]");
  const lightboxImg = lightbox?.querySelector("img");
  if (lightbox && lightboxImg) {
    document.querySelectorAll("[data-zoom]").forEach((el) => {
      el.addEventListener("click", () => {
        const img = el.tagName === "IMG" ? el : el.querySelector("img");
        if (!img) return;
        lightboxImg.src = img.currentSrc || img.src;
        lightboxImg.alt = img.alt || "";
        lightbox.setAttribute("data-open", "");
      });
    });
    lightbox.addEventListener("click", () => lightbox.removeAttribute("data-open"));
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") lightbox.removeAttribute("data-open");
    });
  }

  // ── OS-Aware Install Switcher & 1-Click Copy ─────────────────────────
  const installBox = document.querySelector("[data-install-box]");
  const downloadLabel = document.querySelector("[data-download-label]");
  if (installBox) {
    const tabs = [...installBox.querySelectorAll("[data-os]")];
    const panels = [...installBox.querySelectorAll("[data-os-panel]")];
    function selectOs(os) {
      tabs.forEach((t) => t.setAttribute("aria-selected", String(t.dataset.os === os)));
      panels.forEach((p) => { p.hidden = p.dataset.osPanel !== os; });
    }
    tabs.forEach((t) => t.addEventListener("click", () => selectOs(t.dataset.os)));

    const ua = `${navigator.userAgentData?.platform || ""} ${navigator.platform || ""} ${navigator.userAgent || ""}`.toLowerCase();
    if (ua.includes("linux") && !ua.includes("android")) {
      selectOs(ua.includes("arch") ? "arch" : "debian");
      if (downloadLabel) downloadLabel.textContent = "Download for Linux";
    } else if (ua.includes("mac")) {
      selectOs("macos");
      if (downloadLabel) downloadLabel.textContent = "Download for macOS";
    }

    installBox.querySelectorAll("[data-copy]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const text = btn.dataset.copy || "";
        try {
          await navigator.clipboard.writeText(text);
          const orig = btn.textContent;
          btn.textContent = "Copied";
          btn.classList.add("copied");
          setTimeout(() => {
            btn.textContent = orig;
            btn.classList.remove("copied");
          }, 1600);
        } catch {}
      });
    });
  }
})();
