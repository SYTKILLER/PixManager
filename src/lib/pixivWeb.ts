import { openUrl } from "@tauri-apps/plugin-opener";

/** 在系统浏览器打开 Pixiv 作品页（在线查看器接入前的中转入口） */
export function openIllustPage(illustId: number) {
  void openUrl(`https://www.pixiv.net/artworks/${illustId}`);
}

export function openUserPage(userId: number) {
  void openUrl(`https://www.pixiv.net/users/${userId}`);
}