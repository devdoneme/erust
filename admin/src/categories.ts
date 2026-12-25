import { get } from './api';

export interface Category { id: number; parent_id: number | null; name: string; slug?: string; is_active: boolean; attributes: number; products: number }

export const loadCategories = () => get<Category[]>('v1/admin/categories');

/** "Áo / Áo thun": the root (1) says nothing and is left out. */
export async function categoryOptions() {
    const all = await loadCategories();
    const byId = new Map(all.map((c) => [c.id, c]));
    const path = (c: Category): string => {
        const parent = c.parent_id ? byId.get(c.parent_id) : undefined;
        return parent?.parent_id ? `${path(parent)} / ${c.name}` : c.name;
    };
    return all.filter((c) => c.parent_id).map((c) => ({ value: c.id, label: path(c) }));
}
