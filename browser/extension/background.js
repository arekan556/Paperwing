import { LinkError, sendLinks } from "./common.js";
import { watchDownloads } from "./capture.js";
import { observePages } from "./observer.js";

// Register listeners synchronously on every MV3 service-worker start.
watchDownloads(chrome);
observePages(chrome);

const menus = [
  { id: "pf-link", title: "使用 Peregrine Falcon 下载此链接", contexts: ["link"] },
  { id: "pf-media", title: "发送媒体链接到 Peregrine Falcon", contexts: ["audio", "video", "image"] },
  { id: "pf-selection", title: "发送选中的链接到 Peregrine Falcon", contexts: ["selection"] }
];

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    for (const item of menus) {
      chrome.contextMenus.create({ ...item, documentUrlPatterns: ["http://*/*", "https://*/*"] });
    }
  });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.editable || tab?.incognito || !Number.isInteger(tab?.id) || tab.id < 0) return;
  const tabId = tab.id;
  let input;
  switch (info.menuItemId) {
    case "pf-link": input = info.linkUrl; break;
    case "pf-media": input = info.srcUrl; break;
    case "pf-selection": input = info.selectionText; break;
    default: return;
  }
  let text, color, title;
  try {
    const count = await sendLinks(input);
    text = "✓";
    color = "#126fff";
    title = `已发送 ${count} 个链接，请在桌面端确认。`;
  } catch (error) {
    text = "!";
    color = "#c03d4a";
    title = error instanceof LinkError ? error.message : "发送失败，请重试。";
  }
  // The sender may have closed the tab while the host was starting.
  await Promise.allSettled([
    chrome.action.setBadgeBackgroundColor({ tabId, color }),
    chrome.action.setBadgeText({ tabId, text }),
    chrome.action.setTitle({ tabId, title })
  ]);
});
