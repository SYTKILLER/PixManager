// 从本地缓存解码完整图片，避免把缩放、裁切和查看器控件复制进剪贴板。
async function asPng(src: string): Promise<Blob> {
  const image = new Image();
  image.crossOrigin = "anonymous";
  image.src = src;
  await image.decode();
  const canvas = document.createElement("canvas");
  canvas.width = image.naturalWidth;
  canvas.height = image.naturalHeight;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("无法创建画布");
  context.drawImage(image, 0, 0);
  return new Promise((resolve, reject) => {
    canvas.toBlob(blob => blob ? resolve(blob) : reject(new Error("图片编码失败")), "image/png");
  });
}

export async function copyImage(src: string) {
  // 在点击事件内立即发起写入，图片解码完成后再交付数据。
  await navigator.clipboard.write([new ClipboardItem({ "image/png": asPng(src) })]);
}
