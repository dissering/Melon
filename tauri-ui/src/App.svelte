<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { onMount } from "svelte";
  import { ICONS } from "./lib/icons";
  import { FLAG_CATALOG, type FlagDef } from "./lib/flagCatalog";

  type Recent = { name: string; place_id: number; icon: string; last_played: number };
  type Instance = { name: string; pid: number };
  type Status = {
    melon_version: string;
    roblox_version: string;
    roblox_updated_at: number;
    backend: string;
    render_width: string;
    render_height: string;
    quality_level: string;
    frame_rate_limit: string;
    device: string;
    download_source: string;
    recent: Recent[];
    weekly_hours: number[];
    total_hours: number;
    sessions: number;
    instances: Instance[];
  };

  let status = $state<Status | null>(null);
  let view = $state<"home" | "stats" | "settings">("home");
  let settings = $state<Record<string, string>>({});
  let tab = $state<"graphics" | "display" | "input" | "audio" | "flags" | "device" | "updates" | "general">("graphics");
  let fflags = $state<Record<string, string>>({});
  let flagQuery = $state("");
  let customName = $state("");
  let customValue = $state("");
  let quality = $state(0);
  let error = $state("");
  let playingCounts = $state<Record<string, number>>({});
  let joinOpen = $state(false);
  let joinText = $state("");
  let profileOpen = $state(false);

  const icon = (name: string, size = 20) =>
    `<svg viewBox="0 0 256 256" width="${size}" height="${size}" fill="currentColor" aria-hidden="true"><path d="${ICONS[name] ?? ""}"/></svg>`;

  async function refresh() {
    try {
      status = await invoke<Status>("get_status");
    } catch (e) {
      error = String(e);
    }
  }

  async function loadSettings() {
    try {
      settings = await invoke<Record<string, string>>("get_settings");
      quality = parseInt(settings["graphics.quality_level"] || "0", 10) || 0;
    } catch (e) {
      error = String(e);
    }
  }

  async function loadFlags() {
    try {
      fflags = await invoke<Record<string, string>>("get_fflags");
    } catch (e) {
      error = String(e);
    }
  }

  async function setFlag(name: string, value: string | null) {
    try {
      await invoke("set_fflag", { name, value });
      if (value === null) {
        const { [name]: _gone, ...rest } = fflags;
        fflags = rest;
      } else {
        fflags = { ...fflags, [name]: value };
      }
    } catch (e) {
      error = String(e);
    }
  }

  const flagGroups = $derived(
    FLAG_CATALOG.reduce<string[]>((acc, f) => (acc.includes(f.group) ? acc : [...acc, f.group]), []),
  );
  const catalogNames = new Set(FLAG_CATALOG.flatMap((f) => f.names));
  const customOverrides = $derived(
    Object.entries(fflags).filter(([k]) => !catalogNames.has(k)),
  );
  const filteredFlags = $derived(
    FLAG_CATALOG.filter((f) => {
      const q = flagQuery.trim().toLowerCase();
      return !q || f.names.join(" ").toLowerCase().includes(q) || f.summary.toLowerCase().includes(q) || f.group.toLowerCase().includes(q);
    }),
  );
  const levelActive = (f: FlagDef, li: number) =>
    f.levels?.[li]?.values.every((v, i) => fflags[f.names[i]] === v) ?? false;
  const flagOverridden = (f: FlagDef) => f.names.some((n) => n in fflags);
  async function setLevel(f: FlagDef, li: number) {
    const level = f.levels?.[li];
    if (!level) return;
    for (let i = 0; i < f.names.length; i++) {
      if (level.values[i] !== undefined) await setFlag(f.names[i], level.values[i]);
    }
  }
  async function resetFlag(f: FlagDef) {
    for (const n of f.names) await setFlag(n, null);
  }

  onMount(() => {
    refresh();
    loadSettings();
    loadFlags();
    invoke<Record<string, number>>("get_playing_counts")
      .then((counts) => (playingCounts = counts))
      .catch(() => {});
    const t = setInterval(refresh, 5000);
    return () => clearInterval(t);
  });

  async function play(target?: string) {
    error = "";
    try {
      await invoke("play", { placeId: target ? target : null });
      setTimeout(refresh, 1200);
    } catch (e) {
      error = String(e);
    }
  }

  async function newInstance() {
    try {
      await invoke("play_new_instance");
      setTimeout(refresh, 1200);
    } catch (e) {
      error = String(e);
    }
  }

  let openMenu = $state<string | null>(null);
  const backendOptions = [
    { v: "direct-vulkan", l: "Vulkan (direct)" },
    { v: "opengl", l: "OpenGL" },
    { v: "system", l: "System (OpenGL)" },
    { v: "angle-vulkan", l: "ANGLE on Vulkan" },
    { v: "zink", l: "OpenGL on Vulkan (Zink)" },
    { v: "lavapipe", l: "Vulkan software (Lavapipe)" },
    { v: "angle-swiftshader", l: "ANGLE SwiftShader (software)" },
  ];
  const sourceOptions = [
    { v: "github", l: "GitHub" },
    { v: "apk-pure", l: "APKPure" },
    { v: "auto", l: "Automatic" },
  ];
  const optionLabel = (options: { v: string; l: string }[], value: string) =>
    options.find((o) => o.v === value)?.l ?? value;

  async function save(key: string, value: string) {
    error = "";
    try {
      await invoke("set_setting", { key, value });
      settings[key] = value;
    } catch (e) {
      error = String(e);
    }
  }

  const days = ["S", "M", "T", "W", "T", "F", "S"];
  const weekMax = $derived(Math.max(0.25, ...(status?.weekly_hours ?? [0])));
  const heroName = $derived(
    (status?.recent?.[0]?.name || "Roblox").toUpperCase(),
  );
  const initials = (name: string) =>
    name
      .split(/\s+/)
      .filter(Boolean)
      .slice(0, 2)
      .map((w) => w[0]?.toUpperCase())
      .join("");
  const ago = (ts: number) => {
    const s = Math.max(0, Math.floor(Date.now() / 1000) - ts);
    if (s < 90) return "just now";
    if (s < 3600) return `${Math.round(s / 60)} minutes ago`;
    if (s < 86400) return `${Math.round(s / 3600)} hours ago`;
    return `${Math.round(s / 86400)} days ago`;
  };
  const fmtDate = (epoch: number) =>
    epoch > 0
      ? new Date(epoch * 1000).toLocaleDateString("en-GB", {
          day: "numeric",
          month: "short",
          year: "numeric",
        })
      : "";
  const relDay = (ts: number) => {
    const startOf = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
    const diff = Math.round((startOf(new Date()) - startOf(new Date(ts * 1000))) / 86400000);
    if (diff <= 0) return "today";
    if (diff === 1) return "yesterday";
    return `${diff} days ago`;
  };
  const fmtCount = (n: number) => new Intl.NumberFormat("en-US").format(n);
  const activeInstance = $derived(status?.instances?.[0]?.name ?? "default");
  async function submitJoin() {
    const target = joinText.trim();
    if (!target) return;
    joinOpen = false;
    joinText = "";
    await play(target);
  }
</script>

<div class="window">
  <header class="topbar" data-tauri-drag-region>
    <div class="profile">
      <button class="profile-btn" onclick={() => (profileOpen = !profileOpen)}>
        <span>{activeInstance}</span>
        {@html icon("caret", 13)}
      </button>
      {#if profileOpen}
        <button class="dd-backdrop" aria-label="Close menu" onclick={() => (profileOpen = false)}></button>
        <div class="profile-menu">
          <div class="profile-menu-label">INSTANCES</div>
          <button class="dd-item" onclick={() => (profileOpen = false)}>
            <span>default</span>
          </button>
          {#each status?.instances ?? [] as inst}
            <button class="dd-item" onclick={() => (profileOpen = false)}>
              <span>{inst.name}</span><span class="muted">running · pid {inst.pid}</span>
            </button>
          {/each}
          <button class="dd-item" onclick={async () => { profileOpen = false; await newInstance(); }}>
            <span>New instance</span>
          </button>
        </div>
      {/if}
    </div>
    <div class="top-actions">
      <button class="icon-btn" class:active={view === "settings"} aria-label="Settings" title="Settings" onclick={() => (view = view === "settings" ? "home" : "settings")}>
        {@html icon("squares-four", 18)}
      </button>
      <button class="icon-btn" class:active={view === "stats"} aria-label="Activity" title="Activity" onclick={() => (view = view === "stats" ? "home" : "stats")}>
        {@html icon("list", 18)}
      </button>
      <button class="icon-btn" aria-label="Close" onclick={() => getCurrentWindow().close()}>
        {@html icon("x", 17)}
      </button>
    </div>
  </header>

  <main>
    {#key view}
    {#if view === "home"}
      <div class="scroll">
        <section class="hero2">
          <div class="hero-left">
            <h1 class="wordmark">Melon</h1>
            <div class="ver-line">Stable {status?.melon_version ?? ""}</div>
            <div class="roblox-line">
              Roblox {status?.roblox_version ?? "—"}{#if status?.roblox_updated_at}<span class="dot-sep">·</span>updated {fmtDate(status.roblox_updated_at)}{/if}
            </div>
            <div class="hero-btns">
              <button class="play-pill" onclick={() => play(status?.recent?.[0] ? String(status.recent[0].place_id) : undefined)}>
                {@html icon("play", 15)} Play
              </button>
              <button class="join-pill" onclick={() => (joinOpen = !joinOpen)}>
                {@html icon("link", 15)} Join
              </button>
            </div>
            {#if joinOpen}
              <form class="join-box" onsubmit={(e) => { e.preventDefault(); submitJoin(); }}>
                <input
                  type="text"
                  placeholder="Paste a Roblox link or place ID"
                  bind:value={joinText}
                  autofocus
                />
                <button type="submit" class="join-go">Join</button>
              </form>
            {/if}
          </div>
          <div class="hero-art" aria-hidden="true">
            <img src="/melon.svg" alt="" draggable="false" />
          </div>
        </section>

        <section class="jump">
          <h2>Jump back in</h2>
          <div class="jump-row">
            {#each status?.recent ?? [] as s}
              <button class="jump-card" onclick={() => play(String(s.place_id))} title={s.name}>
                <span class="jump-thumb">
                  {#if s.icon}<img src={s.icon} alt="" loading="lazy" />{:else}<span class="thumb-fallback">{initials(s.name)}</span>{/if}
                  {#if playingCounts[String(s.place_id)] != null}
                    <span class="playing-pill">{fmtCount(playingCounts[String(s.place_id)])} playing</span>
                  {/if}
                </span>
                <span class="jump-title">{s.name}</span>
                <span class="jump-sub">{relDay(s.last_played)}</span>
              </button>
            {:else}
              <p class="jump-empty">Games you join show up here.</p>
            {/each}
          </div>
        </section>
        {#if error}<p class="err">{error}</p>{/if}
      </div>
    {:else if view === "stats"}
      <div class="scroll">
        <div class="view-head"><h2>Activity</h2><p>Your Melon sessions at a glance.</p></div>
        <div class="rows">
          <div class="card">
            <h3>PLAYTIME — LAST 7 DAYS</h3>
            <div class="bars big-chart">
              {#each (status?.weekly_hours ?? [0,0,0,0,0,0,0]) as h, i}
                <div class="bar" class:dim={h === 0} style="height:{Math.max(4, (h / weekMax) * 100)}%; animation-delay:{i * 45}ms"></div>
              {/each}
            </div>
            <div class="days">{#each days as d}<span>{d}</span>{/each}</div>
          </div>
          <div class="card">
            <h3>RUNNING INSTANCES</h3>
            {#if (status?.instances.length ?? 0) === 0}
              <p style="color:#8e8e97;font-size:13px">Nothing running. Press Play on Home.</p>
            {:else}
              {#each status!.instances as inst}
                <div class="sess-row"><span class="dot"></span><strong>{inst.name}</strong><span class="muted">pid {inst.pid}</span></div>
              {/each}
            {/if}
          </div>
          <div class="info-grid">
            <div class="card"><h3>BACKEND</h3><div class="big">{status?.backend ?? "—"}</div></div>
            <div class="card"><h3>QUALITY</h3><div class="big">{status?.quality_level === "0" || !status?.quality_level ? "Auto" : status.quality_level}</div></div>
            <div class="card"><h3>DEVICE</h3><div class="big">{status?.device ?? "—"}</div></div>
          </div>
          <div class="card">
            <h3>RECENT SERVERS</h3>
            {#each status?.recent ?? [] as s}
              <div class="sess-row">
                <button class="circle-btn" aria-label="Play" onclick={() => play(String(s.place_id))}>{@html icon("play", 13)}</button>
                <span>{s.name}</span><span class="muted">{ago(s.last_played)}</span>
              </div>
            {:else}
              <p style="color:#8e8e97;font-size:13px">No servers yet.</p>
            {/each}
          </div>
        </div>
        {#if error}<p class="err">{error}</p>{/if}
      </div>
    {:else}
      <div class="scroll">
        <div class="view-head"><h2>Settings</h2><p>Saved to Melon's core config as you change them.</p></div>
        <div class="tabs">
          <button class:active={tab === "graphics"} onclick={() => (tab = "graphics")}>Graphics</button>
          <button class:active={tab === "display"} onclick={() => (tab = "display")}>Display</button>
          <button class:active={tab === "input"} onclick={() => (tab = "input")}>Input</button>
          <button class:active={tab === "audio"} onclick={() => (tab = "audio")}>Audio</button>
          <button class:active={tab === "flags"} onclick={() => (tab = "flags")}>Flags</button>
          <button class:active={tab === "device"} onclick={() => (tab = "device")}>Device</button>
          <button class:active={tab === "updates"} onclick={() => (tab = "updates")}>Updates</button>
          <button class:active={tab === "general"} onclick={() => (tab = "general")}>General</button>
        </div>
        <div class="rows">
          {#if tab === "graphics"}
            <div class="card">
              <h3>RENDERER</h3>
              <div class="field"><div><div class="f-title">Graphics backend</div></div>
                <div class="dd">
                  <button class="dd-btn" onclick={() => (openMenu = openMenu === "backend" ? null : "backend")}>
                    <span>{optionLabel(backendOptions, settings["graphics.backend"] ?? "direct-vulkan")}</span>
                    {@html icon("caret", 14)}
                  </button>
                  {#if openMenu === "backend"}
                    <button class="dd-backdrop" aria-label="Close menu" onclick={() => (openMenu = null)}></button>
                    <div class="dd-menu">
                      {#each backendOptions as opt}
                        <button class="dd-item" class:sel={(settings["graphics.backend"] ?? "direct-vulkan") === opt.v} onclick={async () => { await save("graphics.backend", opt.v); openMenu = null; }}>
                          <span>{opt.l}</span>{#if (settings["graphics.backend"] ?? "direct-vulkan") === opt.v}<span>{@html icon("check", 14)}</span>{/if}
                        </button>
                      {/each}
                    </div>
                  {/if}
                </div>
              </div>
              <div class="field"><div><div class="f-title">Render width</div></div>
                <input type="text" placeholder="Auto" value={settings["graphics.render_width"] ?? ""} onchange={(e) => save("graphics.render_width", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Render height</div></div>
                <input type="text" placeholder="Auto" value={settings["graphics.render_height"] ?? ""} onchange={(e) => save("graphics.render_height", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Graphics quality</div></div>
                <div class="range-wrap">
                  <input type="range" min="0" max="21" step="1" bind:value={quality} onchange={() => save("graphics.quality_level", String(quality))} />
                  <span class="range-val">{quality === 0 ? "Auto" : quality}</span>
                </div>
              </div>
              <div class="field"><div><div class="f-title">Frame rate cap</div></div>
                <input type="text" placeholder="Unlimited" value={settings["graphics.frame_rate_limit"] ?? ""} onchange={(e) => save("graphics.frame_rate_limit", (e.target as HTMLInputElement).value)} />
              </div>
            </div>
          {:else if tab === "display"}
            <div class="card">
              <h3>WINDOW</h3>
              <div class="field"><div><div class="f-title">Width</div></div>
                <input type="text" placeholder="1280" value={settings["window.width"] ?? ""} onchange={(e) => save("window.width", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Height</div></div>
                <input type="text" placeholder="720" value={settings["window.height"] ?? ""} onchange={(e) => save("window.height", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Title</div></div>
                <input type="text" placeholder="Roblox" value={settings["window.title"] ?? ""} onchange={(e) => save("window.title", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">High-DPI rendering</div></div>
                <button class="toggle" class:on={settings["window.high_dpi"] === "true"} role="switch" aria-checked={settings["window.high_dpi"] === "true"} aria-label="High-DPI rendering" onclick={async () => { const v = settings["window.high_dpi"] === "true" ? "false" : "true"; await save("window.high_dpi", v); settings["window.high_dpi"] = v; }}><span class="knob"></span></button>
              </div>
              <div class="field"><div><div class="f-title">Close Melon on leave</div></div>
                <button class="toggle" class:on={settings["window.close_on_leave"] === "true"} role="switch" aria-checked={settings["window.close_on_leave"] === "true"} aria-label="Close Melon on leave" onclick={async () => { const v = settings["window.close_on_leave"] === "true" ? "false" : "true"; await save("window.close_on_leave", v); settings["window.close_on_leave"] = v; }}><span class="knob"></span></button>
              </div>
            </div>
          {:else if tab === "input"}
            <div class="card">
              <h3>MOUSE AND TOUCH</h3>
              <div class="field"><div><div class="f-title">Raw mouse input</div></div>
                <button class="toggle" class:on={settings["input.raw_mouse"] === "true"} role="switch" aria-checked={settings["input.raw_mouse"] === "true"} aria-label="Raw mouse input" onclick={async () => { const v = settings["input.raw_mouse"] === "true" ? "false" : "true"; await save("input.raw_mouse", v); settings["input.raw_mouse"] = v; }}><span class="knob"></span></button>
              </div>
              <div class="field"><div><div class="f-title">System cursor</div></div>
                <button class="toggle" class:on={settings["input.system_cursor"] === "true"} role="switch" aria-checked={settings["input.system_cursor"] === "true"} aria-label="System cursor" onclick={async () => { const v = settings["input.system_cursor"] === "true" ? "false" : "true"; await save("input.system_cursor", v); settings["input.system_cursor"] = v; }}><span class="knob"></span></button>
              </div>
              <div class="field"><div><div class="f-title">Desktop-drawn game cursor</div></div>
                <button class="toggle" class:on={settings["input.hardware_cursor"] === "true"} role="switch" aria-checked={settings["input.hardware_cursor"] === "true"} aria-label="Desktop-drawn game cursor" onclick={async () => { const v = settings["input.hardware_cursor"] === "true" ? "false" : "true"; await save("input.hardware_cursor", v); settings["input.hardware_cursor"] = v; }}><span class="knob"></span></button>
              </div>
            </div>
          {:else if tab === "audio"}
            <div class="card">
              <h3>DEVICES</h3>
              <div class="field"><div><div class="f-title">Output device</div></div>
                <input type="text" placeholder="default" value={settings["audio.output_device"] ?? ""} onchange={(e) => save("audio.output_device", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Input device</div></div>
                <input type="text" placeholder="default (disabled mutes the microphone)" value={settings["audio.input_device"] ?? ""} onchange={(e) => save("audio.input_device", (e.target as HTMLInputElement).value)} />
              </div>
            </div>
          {:else if tab === "flags"}
            <div class="card">
              <div class="flag-head">
                <h3>FAST FLAGS</h3>
                <button class="btn small" onclick={async () => { await invoke("clear_fflags"); fflags = {}; }}>Reset all</button>
              </div>
              <input class="flag-search" type="text" placeholder="Search flags..." bind:value={flagQuery} />
              {#each flagGroups as group}
                <div class="flag-group">{group.toUpperCase()}</div>
                {#each filteredFlags.filter((f) => f.group === group) as f}
                  <div class="flag-row">
                    <div class="flag-info">
                      <div class="flag-name">{f.names[0]}{#if f.names.length > 1}<span class="flag-alias"> +{f.names.length - 1} more</span>{/if}{#if flagOverridden(f)}<span class="over-dot" aria-hidden="true"></span>{/if}</div>
                      <div class="flag-sum">{f.summary}</div>
                    </div>
                    <div class="flag-ctl">
                      {#if f.kind === "levels"}
                        <div class="seg">
                          {#each f.levels ?? [] as level, li}
                            <button class:on={levelActive(f, li)} onclick={() => setLevel(f, li)}>{level.label}</button>
                          {/each}
                        </div>
                      {:else}
                        <input type="range" min={f.min} max={f.max} step={f.step} value={parseInt(fflags[f.names[0]] ?? String(f.def), 10) || f.def || 0} onchange={(e) => setFlag(f.names[0], (e.target as HTMLInputElement).value)} />
                        <input type="text" class="flag-num" value={fflags[f.names[0]] ?? String(f.def)} onchange={(e) => setFlag(f.names[0], (e.target as HTMLInputElement).value)} />
                      {/if}
                      {#if flagOverridden(f)}
                        <button class="circle-btn small" aria-label="Reset flag" onclick={() => resetFlag(f)}>{@html icon("x", 13)}</button>
                      {/if}
                    </div>
                  </div>
                {/each}
              {/each}
              {#if customOverrides.length > 0}
                <div class="flag-group">CUSTOM OVERRIDES</div>
                {#each customOverrides as [name, value]}
                  <div class="flag-row">
                    <div class="flag-info"><div class="flag-name">{name}</div></div>
                    <div class="flag-ctl">
                      <input type="text" class="flag-num wide" value={value} onchange={(e) => setFlag(name, (e.target as HTMLInputElement).value)} />
                      <button class="circle-btn small" aria-label="Delete override" onclick={() => setFlag(name, null)}>{@html icon("x", 13)}</button>
                    </div>
                  </div>
                {/each}
              {/if}
              <div class="flag-add">
                <input type="text" placeholder="Flag name" bind:value={customName} />
                <input type="text" placeholder="Value" bind:value={customValue} />
                <button class="btn small" onclick={async () => { if (customName.trim()) { await setFlag(customName.trim(), customValue); customName = ""; customValue = ""; } }}>Add</button>
              </div>
            </div>
          {:else if tab === "device"}
            <div class="card">
              <h3>DEVICE IDENTITY</h3>
              <div class="field"><div><div class="f-title">Name</div></div>
                <input type="text" value={settings["device.name"] ?? ""} onchange={(e) => save("device.name", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Platform</div></div>
                <input type="text" value={settings["device.platform"] ?? ""} onchange={(e) => save("device.platform", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Manufacturer</div></div>
                <input type="text" value={settings["device.manufacturer"] ?? ""} onchange={(e) => save("device.manufacturer", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Model</div></div>
                <input type="text" value={settings["device.model"] ?? ""} onchange={(e) => save("device.model", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Chip</div></div>
                <input type="text" value={settings["device.soc_model"] ?? ""} onchange={(e) => save("device.soc_model", (e.target as HTMLInputElement).value)} />
              </div>
            </div>
          {:else if tab === "updates"}
            <div class="card">
              <h3>ROBLOX DOWNLOADS</h3>
              <div class="field"><div><div class="f-title">Download source</div></div>
                <div class="dd">
                  <button class="dd-btn" onclick={() => (openMenu = openMenu === "source" ? null : "source")}>
                    <span>{optionLabel(sourceOptions, settings["updates.source"] ?? "github")}</span>
                    {@html icon("caret", 14)}
                  </button>
                  {#if openMenu === "source"}
                    <button class="dd-backdrop" aria-label="Close menu" onclick={() => (openMenu = null)}></button>
                    <div class="dd-menu">
                      {#each sourceOptions as opt}
                        <button class="dd-item" class:sel={(settings["updates.source"] ?? "github") === opt.v} onclick={async () => { await save("updates.source", opt.v); openMenu = null; }}>
                          <span>{opt.l}</span>{#if (settings["updates.source"] ?? "github") === opt.v}<span>{@html icon("check", 14)}</span>{/if}
                        </button>
                      {/each}
                    </div>
                  {/if}
                </div>
              </div>
            </div>
          {:else}
            <div class="card">
              <h3>ABOUT</h3>
              <div class="field"><div><div class="f-title">Melon</div></div></div>
              <div class="field"><div><div class="f-title">Roblox</div></div></div>
              <div class="field"><div><div class="f-title">Config file</div></div>
                <button class="btn" onclick={() => invoke("open_config_file")}>Open config.json</button>
              </div>
            </div>
          {/if}
        </div>
        {#if error}<p class="err">{error}</p>{/if}
      </div>
    {/if}
    {/key}
  </main>

</div>
