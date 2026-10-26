// Getting a picture ready for a note: downsize in the browser (max 2048 px on the long side, WebP q0.85,
// JPEG where WebP encoding isn't supported; GIFs as-is so they keep animating), then upload it.

import { api, ApiError, errorMessage, IMAGE_TYPES, type ImageType } from '../api';
import { toast } from './toast';

const MAX_SIDE = 2048;
const QUALITY = 0.85;
const MAX_BYTES = 10 * 1024 * 1024;
const OFFLINE = 'Images need a connection';

function encode(canvas: HTMLCanvasElement, type: string): Promise<Blob | null> {
  return new Promise((resolve) => canvas.toBlob(resolve, type, QUALITY));
}

async function decode(file: Blob): Promise<{ source: CanvasImageSource; width: number; height: number; close(): void }> {
  if ('createImageBitmap' in window) {
    try {
      const bmp = await createImageBitmap(file, { imageOrientation: 'from-image' });
      return { source: bmp, width: bmp.width, height: bmp.height, close: () => bmp.close() };
    } catch {
      /* fall back to <img>, which some browsers decode more formats with (e.g. HEIC on Safari) */
    }
  }
  const url = URL.createObjectURL(file);
  try {
    const img = new Image();
    img.decoding = 'async';
    img.src = url;
    await img.decode();
    return { source: img, width: img.naturalWidth, height: img.naturalHeight, close: () => URL.revokeObjectURL(url) };
  } catch (e) {
    URL.revokeObjectURL(url);
    throw e;
  }
}

/** The bytes to upload and their content type. */
export async function prepareImage(file: File): Promise<{ blob: Blob; type: ImageType }> {
  if (file.type === 'image/gif') return { blob: file, type: 'image/gif' };
  const img = await decode(file);
  try {
    const scale = Math.min(1, MAX_SIDE / Math.max(img.width, img.height));
    const w = Math.max(1, Math.round(img.width * scale));
    const h = Math.max(1, Math.round(img.height * scale));
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('no canvas');
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(img.source, 0, 0, w, h);
    let blob = await encode(canvas, 'image/webp');
    let type: ImageType = 'image/webp';
    if (!blob || blob.type !== 'image/webp') {
      // No WebP encoder (older Safari): JPEG has no transparency, so put it on white.
      ctx.globalCompositeOperation = 'destination-over';
      ctx.fillStyle = '#fff';
      ctx.fillRect(0, 0, w, h);
      blob = await encode(canvas, 'image/jpeg');
      type = 'image/jpeg';
    }
    if (!blob) throw new Error('encode failed');
    // Small images that were already fine: keep the original if re-encoding didn't help.
    if (scale === 1 && file.size <= blob.size && (IMAGE_TYPES as readonly string[]).includes(file.type)) {
      return { blob: file, type: file.type as ImageType };
    }
    return { blob, type };
  } finally {
    img.close();
  }
}

/** Downsize + upload one image. Returns its URL, or null after telling the user what went wrong. */
export async function uploadImage(file: File): Promise<string | null> {
  if (navigator.onLine === false) {
    toast(OFFLINE, { icon: 'wifiOff' });
    return null;
  }
  let prepared: { blob: Blob; type: ImageType };
  try {
    prepared = await prepareImage(file);
  } catch (e) {
    console.warn('[weft] could not read image', e);
    toast("Couldn't read that image. Try a JPEG or PNG.");
    return null;
  }
  if (prepared.blob.size > MAX_BYTES) {
    toast('That image is too large (max 10 MB)');
    return null;
  }
  try {
    return (await api.uploadFile(prepared.blob, prepared.type)).url;
  } catch (e) {
    if (e instanceof ApiError && e.offline) toast(OFFLINE, { icon: 'wifiOff' });
    else toast(`Couldn't add the image: ${errorMessage(e)}`, { duration: 4000 });
    return null;
  }
}
