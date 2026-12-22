// 只取消浏览器默认行为，保留组件自己的右键事件和文本编辑菜单。
document.addEventListener("contextmenu", (event) => {
  const target = event.target;
  if (target instanceof HTMLElement && (target.isContentEditable || target.closest("input, textarea"))) return;
  event.preventDefault();
});
