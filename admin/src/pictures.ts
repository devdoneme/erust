import { putFile } from './api';

const WIDEST = 1600;

/** Phones make pictures of several MB; shoppers need far less. Keeps the kind, so the name still fits. */
async function smaller(file: File): Promise<Blob> {
    if (!['image/jpeg', 'image/png', 'image/webp'].includes(file.type)) return file;
    try {
        const picture = await createImageBitmap(file);
        const scale = Math.min(1, WIDEST / Math.max(picture.width, picture.height));
        if (scale === 1 && file.size < 600_000) return file;
        const canvas = document.createElement('canvas');
        canvas.width = Math.round(picture.width * scale);
        canvas.height = Math.round(picture.height * scale);
        canvas.getContext('2d')!.drawImage(picture, 0, 0, canvas.width, canvas.height);
        const made = await new Promise<Blob | null>((done) => { canvas.toBlob(done, file.type, 0.85); });
        return made && made.type === file.type && made.size < file.size ? made : file;
    } catch {
        // The server says what is wrong with it.
        return file;
    }
}

const plain = (name: string) => name.normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/đ/g, 'd').replace(/Đ/g, 'D');

export const addPicture = async (product: number, file: File) =>
    putFile<number>('POST', `v1/products/${product}/images`, await smaller(file), { name: plain(file.name) });

export const addWaiting = async (file: File) =>
    putFile<boolean>('PUT', `v1/admin/system/import-images/${encodeURIComponent(file.name.normalize('NFC'))}`, await smaller(file));
