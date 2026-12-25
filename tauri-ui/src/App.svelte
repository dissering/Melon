<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { onMount } from "svelte";
  import { ICONS } from "./lib/icons";

  type Recent = { name: string; place_id: number; icon: string; last_played: number };
  type Instance = { name: string; pid: number };
  type Status = {
    melon_version: string;
    roblox_version: string;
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
  let tab = $state<"graphics" | "updates" | "general">("graphics");
  let quality = $state(0);
  let error = $state("");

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

  onMount(() => {
    refresh();
    loadSettings();
    const t = setInterval(refresh, 5000);
    return () => clearInterval(t);
  });

  async function play(placeId?: number) {
    error = "";
    try {
      await invoke("play", { placeId: placeId ? String(placeId) : null });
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
</script>

<div class="window">
  <nav class="rail" data-tauri-drag-region>
    <img class="rail-logo" src="/melon.svg" alt="Melon" draggable="false" />
    <button class:active={view === "home"} aria-label="Home" onclick={() => (view = "home")}>
      {@html icon("house", 20)}
    </button>
    <button class:active={view === "stats"} aria-label="Activity" onclick={() => (view = "stats")}>
      {@html icon("chart", 20)}
    </button>
    <button class:active={view === "settings"} aria-label="Settings" onclick={() => (view = "settings")}>
      {@html icon("gear", 20)}
    </button>
    <div class="rail-spacer"></div>
    <button aria-label="New instance" title="New instance" onclick={newInstance}>
      {@html icon("plus", 20)}
    </button>
  </nav>

  <main>
    {#if view === "home"}
      <div class="scroll">
        <section class="hero" data-tauri-drag-region>
          <div class="hero-top">
            <div class="chip" class:live={(status?.instances.length ?? 0) > 0}>
              <span class="dot"></span>
              {#if (status?.instances.length ?? 0) > 0}
                <span>IN GAME</span><span class="sub">{status?.instances.length} instance{status!.instances.length === 1 ? "" : "s"}</span>
              {:else}
                <span>READY</span>
              {/if}
            </div>
            <img class="avatar" src="/melon.svg" alt="" draggable="false" />
            <button class="circle-btn" aria-label="Close" onclick={() => getCurrentWindow().close()}>
              {@html icon("x", 15)}
            </button>
          </div>
          <div class="eyebrow">MOST PLAYED</div>
          <h1>{heroName}</h1>
          <button class="play-btn" onclick={() => play(status?.recent?.[0]?.place_id)}>
            {@html icon("play", 15)} Play
          </button>
        </section>

        <section class="cards">
          <div class="card">
            <h3>WEEKLY ACTIVITY</h3>
            <div class="bars">
              {#each (status?.weekly_hours ?? [0,0,0,0,0,0,0]) as h, i}
                <div class="bar" class:dim={h === 0} style="height:{Math.max(6, (h / weekMax) * 100)}%"></div>
              {/each}
            </div>
            <div class="days">{#each days as d}<span>{d}</span>{/each}</div>
            <div class="foot">HOURS PER DAY</div>
          </div>
          <div class="card">
            <h3>YOUR STATS</h3>
            <div class="stat-nums">
              <div><div class="big">{(status?.total_hours ?? 0).toFixed(1)}h</div><div class="label">PLAYED</div></div>
              <div><div class="big">{status?.sessions ?? 0}</div><div class="label">SESSIONS</div></div>
            </div>
            <div class="foot">ALL INSTANCES</div>
          </div>
          <div class="card">
            <h3>RECENTLY PLAYED</h3>
            <div class="tiles">
              {#each status?.recent ?? [] as s}
                <button class="tile" onclick={() => play(s.place_id)} title={s.name}>
                  <div class="thumb">
                    {#if s.icon}<img src={s.icon} alt="" loading="lazy" />{:else}{initials(s.name)}{/if}
                  </div>
                  <div class="tname">{s.name}</div>
                </button>
              {:else}
                <p style="color:#8e8e97;font-size:12px">Games you join show up here.</p>
              {/each}
            </div>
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
              {#each (status?.weekly_hours ?? [0,0,0,0,0,0,0]) as h}
                <div class="bar" class:dim={h === 0} style="height:{Math.max(4, (h / weekMax) * 100)}%"></div>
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
                <button class="circle-btn" aria-label="Play" onclick={() => play(s.place_id)}>{@html icon("play", 13)}</button>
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
          <button class:active={tab === "updates"} onclick={() => (tab = "updates")}>Updates</button>
          <button class:active={tab === "general"} onclick={() => (tab = "general")}>General</button>
        </div>
        <div class="rows">
          {#if tab === "graphics"}
            <div class="card">
              <h3>RENDERER</h3>
              <div class="field"><div><div class="f-title">Graphics backend</div><div class="f-help">Vulkan is recommended and fastest.</div></div>
                <select value={settings["graphics.backend"] ?? "direct-vulkan"} onchange={(e) => save("graphics.backend", (e.target as HTMLSelectElement).value)}>
                  <option value="direct-vulkan">Vulkan (direct)</option>
                  <option value="opengl">OpenGL</option>
                  <option value="system">System (OpenGL)</option>
                  <option value="angle-vulkan">ANGLE on Vulkan</option>
                </select>
              </div>
              <div class="field"><div><div class="f-title">Render width</div><div class="f-help">Internal render width in pixels; 0 uses the window width.</div></div>
                <input type="text" placeholder="Auto" value={settings["graphics.render_width"] ?? ""} onchange={(e) => save("graphics.render_width", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Render height</div><div class="f-help">Internal render height in pixels; 0 uses the window height.</div></div>
                <input type="text" placeholder="Auto" value={settings["graphics.render_height"] ?? ""} onchange={(e) => save("graphics.render_height", (e.target as HTMLInputElement).value)} />
              </div>
              <div class="field"><div><div class="f-title">Graphics quality</div><div class="f-help">Auto lets Roblox choose a quality level.</div></div>
                <div class="range-wrap">
                  <input type="range" min="0" max="21" step="1" bind:value={quality} onchange={() => save("graphics.quality_level", String(quality))} />
                  <span class="range-val">{quality === 0 ? "Auto" : quality}</span>
                </div>
              </div>
              <div class="field"><div><div class="f-title">Frame rate cap</div><div class="f-help">Leave blank to use the Roblox default.</div></div>
                <input type="text" placeholder="Unlimited" value={settings["graphics.frame_rate_limit"] ?? ""} onchange={(e) => save("graphics.frame_rate_limit", (e.target as HTMLInputElement).value)} />
              </div>
            </div>
          {:else if tab === "updates"}
            <div class="card">
              <h3>ROBLOX DOWNLOADS</h3>
              <div class="field"><div><div class="f-title">Download source</div><div class="f-help">GitHub uses the android-runner releases and is the default.</div></div>
                <select value={settings["updates.source"] ?? "github"} onchange={(e) => save("updates.source", (e.target as HTMLSelectElement).value)}>
                  <option value="github">GitHub</option>
                  <option value="apk-pure">APKPure</option>
                  <option value="auto">Automatic</option>
                </select>
              </div>
            </div>
          {:else}
            <div class="card">
              <h3>ABOUT</h3>
              <div class="field"><div><div class="f-title">Melon</div><div class="f-help">{status?.melon_version ?? "—"}</div></div></div>
              <div class="field"><div><div class="f-title">Roblox</div><div class="f-help">{status?.roblox_version || "Not downloaded yet"}</div></div></div>
              <div class="field"><div><div class="f-title">Config file</div><div class="f-help">Everything the CLI and core share.</div></div>
                <button class="btn" onclick={() => invoke("open_config_file")}>Open config.json</button>
              </div>
            </div>
          {/if}
        </div>
        {#if error}<p class="err">{error}</p>{/if}
        <p class="save-note">Changes write Melon's core config (config.yaml). Texture compression, smooth loading, multithreaded rendering, physics throughput and GameMode are built in — no toggles.</p>
      </div>
    {/if}
  </main>
</div>
