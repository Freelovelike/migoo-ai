import { invoke } from "@tauri-apps/api/core";

type ProfileView = {
  id: string;
  name: string;
  color: string;
  createdAt: number;
  lastLaunchedAt: number | null;
  note: string;
  email: string;
  recoveryEmail: string;
  hasPassword: boolean;
  autoLogin: boolean;
  loginStatus: string;
  loginMessage: string;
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
  autoLogin: boolean;
  chromeSignin: string;
  profiles: ProfileView[];
  runningCount: number;
};

type AccountRow = {
  email: string;
  password: string;
  recoveryEmail: string;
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
const accountDialog = document.querySelector("#account-dialog") as HTMLDialogElement;
const autoLoginPill = document.querySelector("#autologin-pill") as HTMLElement;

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

function loginLed(p: ProfileView): { cls: string; text: string } {
  if (p.loginStatus === "loggingIn") return { cls: "busy", text: "正在自动登录" };
  if (p.loginStatus === "ok" && p.running) return { cls: "on", text: "已自动登录" };
  if (p.loginStatus === "needsManual") return { cls: "warn", text: "需手动验证" };
  if (p.loginStatus === "failed") return { cls: "bad", text: "自动登录失败" };
  if (p.running) return { cls: "on", text: "运行中" };
  return { cls: "", text: "未启动" };
}

function accountHint(p: ProfileView, globalAuto: boolean): string {
  if (p.email) {
    const bits = [p.email];
    if (p.hasPassword && p.autoLogin && globalAuto) bits.push("打开将自动登录");
    else if (p.hasPassword) bits.push("已保存密码");
    else bits.push("未保存密码");
    return bits.join(" · ");
  }
  return p.note || "点「账号」填写 Google 邮箱和密码，打开即可自动登录";
}

function render() {
  if (!snapshot) return;
  const { chromeFound, detectedChromePath, chromePath, runningCount, profiles, startUrl, autoLogin } = snapshot;

  chromePill.textContent = chromeFound
    ? "Chrome 已就绪"
    : "未找到 Chrome";
  chromePill.className = `pill ${chromeFound ? "ok" : "bad"}`;

  runningPill.textContent = `${runningCount} 个窗口在跑`;
  autoLoginPill.textContent = autoLogin ? "自动登录 开" : "自动登录 关";
  autoLoginPill.className = `pill ${autoLogin ? "ok" : ""}`;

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
  (settingsForm.elements.namedItem("autoLogin") as HTMLInputElement).checked = snapshot.autoLogin;
  const chromeSigninEl = settingsForm.elements.namedItem("chromeSignin") as HTMLSelectElement;
  chromeSigninEl.value = snapshot.chromeSignin === "continue" ? "continue" : "skip";
  detectedPath.textContent = detectedChromePath
    ? `自动检测到：${detectedChromePath}`
    : "未能自动检测，请手动填写 chrome.exe 路径";

  if (profiles.length === 0) {
    board.innerHTML = `
      <div class="empty">
        <div>
          <h2>还没有独立窗口</h2>
          <p>每个窗口都会拉起一份隔离的 Chrome 配置。导入账号或填写密码后，打开窗口会自动登录 ${hostOf(startUrl)}。</p>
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
      const led = loginLed(p);
      const msg = p.loginMessage && p.loginStatus !== "ok" ? p.loginMessage : "";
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
            <p class="note">${escapeHtml(accountHint(p, autoLogin))}</p>
            ${msg ? `<p class="login-msg">${escapeHtml(msg)}</p>` : ""}
            <div class="meta">
              <span class="led ${led.cls}"><b></b>${led.text}</span>
              <span>${formatTime(p.lastLaunchedAt)}</span>
            </div>
          </div>
          <div class="card-actions">
            <button class="btn primary grow" data-act="launch" type="button">${p.running ? "再开一页" : "打开窗口"}</button>
            <button class="btn" data-act="stop" type="button" ${p.running ? "" : "disabled"}>关闭</button>
            <button class="btn ghost" data-act="account" type="button">账号</button>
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

function asAccount(email: string, password = "", recoveryEmail = ""): AccountRow | null {
  const e = email.trim();
  if (!e.includes("@")) return null;
  return { email: e, password: password.trim(), recoveryEmail: recoveryEmail.trim() };
}

function parseJsonImport(text: string): AccountRow[] | null {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return null;
  }
  const rows = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as { accounts?: unknown }).accounts)
      ? (raw as { accounts: unknown[] }).accounts
      : null;
  if (!rows) return null;

  const accounts: AccountRow[] = [];
  for (const row of rows) {
    if (typeof row === "string") {
      const acc = asAccount(row);
      if (acc) accounts.push(acc);
    } else if (row && typeof row === "object") {
      const rec = row as {
        email?: string;
        name?: string;
        password?: string;
        pass?: string;
        recovery?: string;
        recoveryEmail?: string;
        backup?: string;
      };
      const acc = asAccount(
        String(rec.email || rec.name || ""),
        String(rec.password || rec.pass || ""),
        String(rec.recoveryEmail || rec.recovery || rec.backup || "")
      );
      if (acc) accounts.push(acc);
    }
  }
  return accounts;
}

function parseTxtImport(text: string): AccountRow[] {
  const accounts: AccountRow[] = [];
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim().replace(/^\uFEFF/, "");
    if (!line) continue;
    const parts = line.split("|").map((p) => p.trim());
    const acc = asAccount(parts[0] ?? "", parts[1] ?? "", parts[2] ?? "");
    if (acc) accounts.push(acc);
  }
  return accounts;
}

function dedupeAccounts(accounts: AccountRow[]): AccountRow[] {
  const seen = new Set<string>();
  const unique: AccountRow[] = [];
  for (const acc of accounts) {
    const key = acc.email.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    unique.push(acc);
  }
  return unique;
}

function profileKey(p: ProfileView): string {
  return (p.email || p.note).trim().toLowerCase();
}

async function importAccountFile(file: File) {
  const text = await file.text();
  const isTxt = file.name.toLowerCase().endsWith(".txt") || file.type === "text/plain";
  const accounts = dedupeAccounts(isTxt ? parseTxtImport(text) : parseJsonImport(text) ?? []);

  if (accounts.length === 0) {
    toast(isTxt ? "TXT 中没有识别到邮箱" : "需要一个账号数组，例如 [{ email, password }]", true);
    return;
  }

  const existing = snapshot?.profiles ?? [];
  const byEmail = new Map(existing.map((p) => [profileKey(p), p]));
  const fresh: AccountRow[] = [];
  const updates: { profile: ProfileView; acc: AccountRow }[] = [];
  for (const acc of accounts) {
    const hit = byEmail.get(acc.email.toLowerCase());
    if (hit) updates.push({ profile: hit, acc });
    else fresh.push(acc);
  }

  if (fresh.length === 0 && updates.every((u) => !u.acc.password)) {
    toast("这些邮箱都已经在窗口列表里了");
    return;
  }

  await withBusy(async () => {
    let next = snapshot;
    let created = 0;
    let updated = 0;
    for (const acc of fresh) {
      next = await api<Snapshot>("create_profile", {
        name: localPart(acc.email),
        note: acc.email,
        email: acc.email,
        password: acc.password || null,
        recoveryEmail: acc.recoveryEmail || null,
        autoLogin: true,
      });
      created += 1;
    }
    for (const { profile, acc } of updates) {
      if (!acc.password && !acc.recoveryEmail) continue;
      next = await api<Snapshot>("update_profile", {
        id: profile.id,
        email: acc.email,
        password: acc.password || null,
        recoveryEmail: acc.recoveryEmail || null,
        autoLogin: true,
      });
      updated += 1;
    }
    if (next) await apply(next);
    const bits = [];
    if (created) bits.push(`新建 ${created} 个窗口`);
    if (updated) bits.push(`更新 ${updated} 个账号`);
    toast(bits.join("，") + "。打开窗口即可自动登录");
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

function askAccount(profile: ProfileView): Promise<{
  email: string;
  password: string;
  recoveryEmail: string;
  autoLogin: boolean;
} | null> {
  const emailEl = document.querySelector("#account-email") as HTMLInputElement;
  const passwordEl = document.querySelector("#account-password") as HTMLInputElement;
  const recoveryEl = document.querySelector("#account-recovery") as HTMLInputElement;
  const autoEl = document.querySelector("#account-autologin") as HTMLInputElement;
  emailEl.value = profile.email || profile.note || "";
  passwordEl.value = "";
  passwordEl.placeholder = profile.hasPassword ? "已保存，留空则不修改" : "Google 密码";
  recoveryEl.value = profile.recoveryEmail || "";
  autoEl.checked = profile.autoLogin;
  accountDialog.showModal();
  emailEl.focus();
  return new Promise((resolve) => {
    const cancel = document.querySelector("#account-cancel") as HTMLButtonElement;
    const onClose = () => {
      accountDialog.removeEventListener("close", onClose);
      cancel.removeEventListener("click", onCancel);
      if (accountDialog.returnValue !== "ok") {
        resolve(null);
        return;
      }
      resolve({
        email: emailEl.value.trim(),
        password: passwordEl.value,
        recoveryEmail: recoveryEl.value.trim(),
        autoLogin: autoEl.checked,
      });
    };
    const onCancel = () => accountDialog.close("cancel");
    cancel.addEventListener("click", onCancel);
    accountDialog.addEventListener("close", onClose);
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
    await withBusy(async () => {
      await apply(await api("launch_profile", { id }));
      const p = snapshot?.profiles.find((x) => x.id === id);
      if (p?.loginStatus === "loggingIn") toast("已打开，正在自动登录 Google…");
    });
    return;
  }
  if (act === "account") {
    const saved = await askAccount(profile);
    if (!saved) return;
    await withBusy(async () => {
      await apply(
        await api("update_profile", {
          id,
          email: saved.email,
          password: saved.password || null,
          recoveryEmail: saved.recoveryEmail,
          autoLogin: saved.autoLogin,
          note: profile.note || saved.email,
        })
      );
      toast(saved.password ? "账号已保存，打开窗口将自动登录" : "账号已更新");
    });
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
      toast("已清除该窗口登录态，下次打开会重新自动登录");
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
  void importAccountFile(file);
});
document.querySelector("#btn-launch-all")?.addEventListener("click", () => {
  void withBusy(async () => {
    await apply(await api("launch_all"));
    const logging = snapshot?.profiles.some((p) => p.loginStatus === "loggingIn");
    toast(logging ? "已并行打开全部窗口，正在同时自动登录" : "已并行打开全部窗口");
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
autoLoginPill.addEventListener("click", () => toggleDrawer("settings-drawer", true));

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
          autoLogin: data.get("autoLogin") === "on",
          chromeSignin: String(data.get("chromeSignin") ?? "skip"),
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
