import { ProFormSelect } from '@ant-design/pro-components';

export interface StoreView { id: number; name: string; website: string }

const EVERYWHERE = 'Tất cả cửa hàng';

export const storeName = (stores: StoreView[], id: number) => (id === 0 ? EVERYWHERE : stores.find((s) => s.id === id)?.name ?? `#${id}`);

/** Which store view something is for. A shop with only one need not be asked. */
export function StoreField({ stores }: { stores: StoreView[] }) {
    return (
        <ProFormSelect name="store_id" label="Cửa hàng" allowClear={false} hidden={stores.length < 2} extra="Bản riêng của một cửa hàng được dùng thay bản chung."
            options={[{ value: 0, label: EVERYWHERE }, ...stores.map((s) => ({ value: s.id, label: `${s.website} / ${s.name}` }))]} />
    );
}
