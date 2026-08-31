import { invoke } from "@tauri-apps/api/core";

type ProfileView = {
  id: string;
  name: string;
  color: string;
  createdAt: number;
  lastLaunchedAt: number | null;
  note: string;
  running: boolean;
  pidCount: number;
};

type Snapshot = {
  chromePath: string | null;
  detectedChromePath: string | null;
  chromeFound: boolean;
  startUrl: string;
  windowWidth: number;
  windowHeight: number;
  staggerMs: number;
  profiles: ProfileView[];
  runningCount: number;
};

const board = document.querySelector("#board") as HTMLElement;
const chromePill = document.querySelector("#chrome-pill") as HTMLElement;
const runningPill = document.querySelector("#running-pill") as HTMLElement;
const chromeBanner = document.querySelector("#chrome-banner") as HTMLElement;
const helpDrawer = document.querySelector("#help-drawer") as HTMLElement;
const settingsDrawer = document.querySelector("#settings-drawer") as HTMLElement;
const settingsForm = document.querySelector("#settings-form") as HTMLFormElement;
const detectedPath = document.querySelector("#detected-path") as HTMLElement;
const toasts = document.querySelector("#toasts") as HTMLElement;
const promptDialog = document.querySelector("#prompt-dialog") as HTMLDialogElement;
const confirmDialog = document.querySelector("#confirm-dialog") as HTMLDialogElement;

let snapshot: Snapshot | null = null;
let busy = false;

async function api<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args);
}

function toast(message: string, err = false) {
  const el = document.createElement("div");
  el.className = `toast${err ? " err" : ""}`;
  el.textContent = message;
  toasts.appendChild(el);
  setTimeout(() => el.remove(), 3600);
}

async function withBusy<T>(fn: () => Promise<T>): Promise<T | undefined> {
  if (busy) return;
  busy = true;
  setLaunchButtons(true);
  try {
    return await fn();
  } catch (e) {
    toast(String(e), true);
  } finally {
    busy = false;
    setLaunchButtons(false);
  }
}

function setLaunchButtons(disabled: boolean) {
  for (const id of ["btn-new", "btn-batch", "btn-import", "btn-launch-all", "btn-stop-all"]) {
    const btn = document.getElementById(id) as HTMLButtonElement | null;
    if (btn) btn.disabled = disabled;
  }
}

function formatTime(ms: number | null): string {
  if (!ms) return "尚未打开";
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}/${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

function render() {
  if (!snapshot) return;
  const { chromeFound, detectedChromePath, chromePath, runningCount, profiles, startUrl } = snapshot;

  chromePill.textContent = chromeFound
    ? "Chrome 已就绪"
    : "未找到 Chrome";
  chromePill.className = `pill ${chromeFound ? "ok" : "bad"}`;

  runningPill.textContent = `${runningCount} 个窗口在跑`;

  if (!chromeFound) {
    chromeBanner.classList.remove("hidden");
    chromeBanner.textContent =
      "没有检测到 Google Chrome。请先安装，或在设置里填写 chrome.exe 路径。内置窗口无法完成谷歌登录。";
  } else {
    chromeBanner.classList.add("hidden");
  }

  (settingsForm.elements.namedItem("startUrl") as HTMLInputElement).value = snapshot.startUrl;
  (settingsForm.elements.namedItem("chromePath") as HTMLInputElement).value = chromePath ?? "";
  (settingsForm.elements.namedItem("windowWidth") as HTMLInputElement).value = String(snapshot.windowWidth);
  (settingsForm.elements.namedItem("windowHeight") as HTMLInputElement).value = String(snapshot.windowHeight);
  (settingsForm.elements.namedItem("staggerMs") as HTMLInputElement).value = String(snapshot.staggerMs);
  detectedPath.textContent = detectedChromePath
    ? `自动检测到：${detectedChromePath}`
    : "未能自动检测，请手动填写 chrome.exe 路径";

  if (profiles.length === 0) {
    board.innerHTML = `
      <div class="empty">
        <div>
          <h2>还没有独立窗口</h2>
          <p>每个窗口都会拉起一份隔离的 Chrome 配置，用来打开 ${hostOf(startUrl)} 并完成 Continue with Google。</p>
          <button class="btn primary" id="empty-new" type="button">创建第一个窗口</button>
        </div>
      </div>
    `;
    document.querySelector("#empty-new")?.addEventListener("click", () => void createOne());
    return;
  }

  board.innerHTML = profiles
    .map((p, i) => {
      const idx = String(i + 1).padStart(2, "0");
      return `
        <article class="card" data-id="${p.id}">
          <div class="fake-chrome">
            <span class="dots" aria-hidden="true"><i></i><i></i><i></i></span>
            <span class="omnibox">${hostOf(startUrl)}</span>
          </div>
          <div class="card-body">
            <div class="idx">SLOT ${idx}</div>
            <div class="card-title">
              <span class="swatch" style="background:${p.color}"></span>
              <span>${escapeHtml(p.name)}</span>
            </div>
            <p class="note">${escapeHtml(p.note || "备注可写这个窗口对应的 Google 账号")}</p>
            <div class="meta">
              <span class="led ${p.running ? "on" : ""}"><b></b>${p.running ? "运行中" : "未启动"}</span>
              <span>${formatTime(p.lastLaunchedAt)}</span>
            </div>
          </div>
          <div class="card-actions">
            <button class="btn primary grow" data-act="launch" type="button">${p.running ? "再开一页" : "打开窗口"}</button>
            <button class="btn" data-act="stop" type="button" ${p.running ? "" : "disabled"}>关闭</button>
            <button class="btn ghost" data-act="rename" type="button">改名</button>
            <button class="btn ghost" data-act="note" type="button">备注</button>
            <button class="btn ghost" data-act="folder" type="button">目录</button>
            <button class="btn ghost" data-act="reset" type="button">重置登录</button>
            <button class="btn danger-ghost" data-act="delete" type="button">删除</button>
          </div>
        </article>
      `;
    })
    .join("");
}

function escapeHtml(s: string): string {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

async function refresh() {
  snapshot = await api<Snapshot>("get_snapshot");
  render();
}

async function apply(next: Snapshot) {
  snapshot = next;
  render();
}

async function createOne() {
  const name = await ask("新建窗口", "给这个 Chrome 窗口起个名字，例如「工作号」。", nextDefaultName());
  if (name === null) return;
  await withBusy(async () => {
    await apply(await api("create_profile", { name: name.trim() || null }));
  });
}

function nextDefaultName(): string {
  const n = (snapshot?.profiles.length ?? 0) + 1;
  return `窗口 ${n}`;
}

function localPart(email: string): string {
  const at = email.indexOf("@");
  return at > 0 ? email.slice(0, at) : email;
}

async function importJsonFile(file: File) {
  let raw: unknown;
  try {
    raw = JSON.parse(await file.text());
  } catch {
    toast("JSON 无法解析", true);
    return;
  }
  const rows = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as { accounts?: unknown }).accounts)
      ? (raw as { accounts: unknown[] }).accounts
      : null;
  if (!rows) {
    toast("需要一个账号数组，例如 [{ email }]", true);
    return;
  }
  const emails: string[] = [];
  for (const row of rows) {
    if (typeof row === "string" && row.includes("@")) emails.push(row.trim());
    else if (row && typeof row === "object") {
      const email = String((row as { email?: string; name?: string }).email || (row as { name?: string }).name || "").trim();
      if (email.includes("@")) emails.push(email);
    }
  }
  const existing = new Set((snapshot?.profiles ?? []).map((p) => p.note.toLowerCase()));
  const fresh = emails.filter((e) => !existing.has(e.toLowerCase()));
  if (fresh.length === 0) {
    toast("这些邮箱都已经在窗口列表里了");
    return;
  }
  await withBusy(async () => {
    let next = snapshot;
    for (const email of fresh) {
      next = await api<Snapshot>("create_profile", {
        name: localPart(email),
        note: email,
      });
    }
    if (next) await apply(next);
    toast(`已导入 ${fresh.length} 个窗口（只写入邮箱，不保存密码）`);
  });
}

async function createBatch() {
  const raw = await ask("批量新建", "一次创建多少个独立窗口？（1–30）", "3");
  if (raw === null) return;
  const count = Number(raw);
  if (!Number.isInteger(count) || count < 1 || count > 30) {
    toast("请输入 1 到 30 的整数", true);
    return;
  }
  await withBusy(async () => {
    await apply(await api("create_profiles", { count }));
    toast(`已创建 ${count} 个窗口`);
  });
}

function ask(title: string, copy: string, initial: string): Promise<string | null> {
  const titleEl = document.querySelector("#prompt-title") as HTMLElement;
  const copyEl = document.querySelector("#prompt-copy") as HTMLElement;
  const input = document.querySelector("#prompt-input") as HTMLInputElement;
  titleEl.textContent = title;
  copyEl.textContent = copy;
  input.value = initial;
  promptDialog.showModal();
  input.focus();
  input.select();
  return new Promise((resolve) => {
    const cancel = document.querySelector("#prompt-cancel") as HTMLButtonElement;
    const onClose = () => {
      promptDialog.removeEventListener("close", onClose);
      cancel.removeEventListener("click", onCancel);
      resolve(promptDialog.returnValue === "ok" ? input.value : null);
    };
    const onCancel = () => promptDialog.close("cancel");
    cancel.addEventListener("click", onCancel);
    promptDialog.addEventListener("close", onClose);
  });
}

function confirmAction(title: string, copy: string): Promise<boolean> {
  const titleEl = document.querySelector("#confirm-title") as HTMLElement;
  const copyEl = document.querySelector("#confirm-copy") as HTMLElement;
  titleEl.textContent = title;
  copyEl.textContent = copy;
  confirmDialog.showModal();
  return new Promise((resolve) => {
    const cancel = document.querySelector("#confirm-cancel") as HTMLButtonElement;
    const onClose = () => {
      confirmDialog.removeEventListener("close", onClose);
      cancel.removeEventListener("click", onCancel);
      resolve(confirmDialog.returnValue === "ok");
    };
    const onCancel = () => confirmDialog.close("cancel");
    cancel.addEventListener("click", onCancel);
    confirmDialog.addEventListener("close", onClose);
  });
}

board.addEventListener("click", (ev) => {
  const btn = (ev.target as HTMLElement).closest("button") as HTMLButtonElement | null;
  if (!btn) return;
  const card = btn.closest(".card") as HTMLElement | null;
  if (!card) return;
  const id = card.dataset.id;
  if (!id) return;
  const act = btn.dataset.act;
  void handleCardAction(id, act);
});

async function handleCardAction(id: string, act: string | undefined) {
  const profile = snapshot?.profiles.find((p) => p.id === id);
  if (!profile || !act) return;

  if (act === "launch") {
    await withBusy(async () => apply(await api("launch_profile", { id })));
    return;
  }
  if (act === "stop") {
    await withBusy(async () => apply(await api("stop_profile", { id })));
    return;
  }
  if (act === "rename") {
    const name = await ask("改名", "窗口名称会写进 Chrome 配置，方便辨认。", profile.name);
    if (name === null || !name.trim()) return;
    await withBusy(async () => apply(await api("update_profile", { id, name: name.trim() })));
    return;
  }
  if (act === "note") {
    const note = await ask("备注", "例如填写这个窗口登录的 Google 邮箱。", profile.note);
    if (note === null) return;
    await withBusy(async () => apply(await api("update_profile", { id, note })));
    return;
  }
  if (act === "folder") {
    try {
      await api("open_profile_dir", { id });
    } catch (e) {
      toast(String(e), true);
    }
    return;
  }
  if (act === "reset") {
    const ok = await confirmAction(
      "重置登录",
      `将清除「${profile.name}」的 Cookie 和登录态，Google / Migoo 需要重新登录。窗口配置还在。`
    );
    if (!ok) return;
    await withBusy(async () => {
      await apply(await api("reset_profile_session", { id }));
      toast("已清除该窗口登录态");
    });
    return;
  }
  if (act === "delete") {
    const ok = await confirmAction(
      "删除窗口",
      `删除「${profile.name}」会同时删掉这份 Chrome 配置和所有登录状态，且不能恢复。`
    );
    if (!ok) return;
    await withBusy(async () => apply(await api("delete_profile", { id })));
  }
}

function toggleDrawer(id: string, show?: boolean) {
  const el = document.getElementById(id);
  if (!el) return;
  const shouldShow = show ?? el.classList.contains("hidden");
  helpDrawer.classList.add("hidden");
  settingsDrawer.classList.add("hidden");
  if (shouldShow) el.classList.remove("hidden");
}

document.querySelector("#btn-new")?.addEventListener("click", () => void createOne());
document.querySelector("#btn-batch")?.addEventListener("click", () => void createBatch());
document.querySelector("#btn-import")?.addEventListener("click", () => {
  (document.querySelector("#import-file") as HTMLInputElement).click();
});
document.querySelector("#import-file")?.addEventListener("change", (ev) => {
  const input = ev.target as HTMLInputElement;
  const file = input.files?.[0];
  input.value = "";
  if (!file) return;
  void importJsonFile(file);
});
document.querySelector("#btn-launch-all")?.addEventListener("click", () => {
  void withBusy(async () => {
    await apply(await api("launch_all"));
    toast("已按间隔依次打开全部窗口");
  });
});
document.querySelector("#btn-stop-all")?.addEventListener("click", () => {
  void withBusy(async () => {
    await apply(await api("stop_all"));
    toast("已关闭全部窗口");
  });
});
document.querySelector("#btn-help")?.addEventListener("click", () => toggleDrawer("help-drawer"));
document.querySelector("#btn-settings")?.addEventListener("click", () => toggleDrawer("settings-drawer"));

document.querySelectorAll("[data-close]").forEach((btn) => {
  btn.addEventListener("click", () => {
    const id = (btn as HTMLElement).dataset.close;
    if (id) document.getElementById(id)?.classList.add("hidden");
  });
});

settingsForm.addEventListener("submit", (e) => {
  e.preventDefault();
  const data = new FormData(settingsForm);
  void withBusy(async () => {
    await apply(
      await api("update_settings", {
        patch: {
          startUrl: String(data.get("startUrl") ?? ""),
          chromePath: String(data.get("chromePath") ?? ""),
          windowWidth: Number(data.get("windowWidth")),
          windowHeight: Number(data.get("windowHeight")),
          staggerMs: Number(data.get("staggerMs")),
        },
      })
    );
    toast("设置已保存");
    settingsDrawer.classList.add("hidden");
  });
});

window.addEventListener("DOMContentLoaded", () => {
  void refresh().catch((e) => toast(String(e), true));
  setInterval(() => {
    if (!busy) void refresh().catch(() => undefined);
  }, 2000);
});
