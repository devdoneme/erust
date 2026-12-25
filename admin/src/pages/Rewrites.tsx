import { useRef, useState } from 'react';
import { type ActionType, ModalForm, PageContainer, ProFormSelect, ProFormText, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space, Typography } from 'antd';
import { del, get, message as text, post, put } from '../api';
import { inVietnamese } from '../operations';
import { StoreField, storeName, type StoreView } from '../storeviews';

interface Rewrite { id: number; store_id: number; request_path: string; target_path: string; redirect_type: number }

const TYPES: Record<number, string> = { 0: 'Giữ địa chỉ cũ trên trình duyệt', 301: 'Chuyển hẳn (301)', 302: 'Chuyển tạm (302)' };

/** People paste addresses; only the part after the shop's own name is kept. */
const local = (path: string) => {
    const typed = path.trim();
    return (typed.startsWith(`${window.location.origin}/`) ? typed.slice(window.location.origin.length) : typed).replace(/^\/+/, '');
};

export default function Rewrites() {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [stores, setStores] = useState<StoreView[]>([]);
    const form = (r?: Rewrite) => (
        <ModalForm<Omit<Rewrite, 'id'>> key="form" title={r ? 'Sửa chuyển hướng' : 'Thêm chuyển hướng'} width={520} modalProps={{ destroyOnHidden: true }}
            initialValues={r ?? { store_id: 0, redirect_type: 301 }} trigger={r ? <a>Sửa</a> : <Button type="primary">Thêm chuyển hướng</Button>}
            onFinish={async (v) => {
                const body = { store_id: v.store_id, redirect_type: v.redirect_type, request_path: local(v.request_path), target_path: local(v.target_path) };
                try {
                    await (r ? put(`v1/admin/rewrites/${r.id}`, body) : post('v1/admin/rewrites', body));
                    void table.current?.reload();
                    return true;
                } catch (e) {
                    message.error(inVietnamese(text(e)));
                    return false;
                }
            }}>
            <ProFormText name="request_path" label="Từ địa chỉ" placeholder="khuyen-mai-cu.html" fieldProps={{ prefix: '/' }} rules={[{ required: true, whitespace: true }]} />
            <ProFormText name="target_path" label="Đến địa chỉ" placeholder="page/khuyen-mai" fieldProps={{ prefix: '/' }} rules={[{ required: true, whitespace: true }]} extra="Trong cửa hàng này, không chuyển sang trang web khác được." />
            <ProFormSelect name="redirect_type" label="Kiểu" allowClear={false} options={Object.entries(TYPES).map(([k, label]) => ({ value: Number(k), label }))} />
            <StoreField stores={stores} />
        </ModalForm>
    );
    return (
        <PageContainer title="Chuyển hướng địa chỉ" subTitle="Đưa địa chỉ cũ hoặc địa chỉ dễ nhớ đến đúng trang">
            <ProTable<Rewrite> rowKey="id" actionRef={table} options={{ density: false, setting: false, search: { placeholder: 'Địa chỉ' } }} search={false} pagination={{ defaultPageSize: 20 }} scroll={{ x: 'max-content' }}
                toolBarRender={() => [form()]}
                request={async ({ current: page, pageSize: size, keyword: q }) => {
                    const found = await get<{ items: Rewrite[]; total: number; stores: StoreView[] }>('v1/admin/rewrites', { q, page, size });
                    setStores(found.stores);
                    return { data: found.items, total: found.total, success: true };
                }}
                onRequestError={(e) => message.error(text(e))}
                columns={[
                    { title: 'Từ', render: (_, r) => <Typography.Text code>/{r.request_path}</Typography.Text> },
                    { title: 'Đến', render: (_, r) => <a href={`/${r.target_path}`} target="_blank" rel="noreferrer">/{r.target_path}</a> },
                    { title: 'Kiểu', render: (_, r) => TYPES[r.redirect_type] },
                    { title: 'Cửa hàng', hidden: stores.length < 2, render: (_, r) => storeName(stores, r.store_id) },
                    {
                        title: '', render: (_, r) => (
                            <Space>
                                {form(r)}
                                <Popconfirm title={`Xóa chuyển hướng /${r.request_path}?`} onConfirm={() => del(`v1/admin/rewrites/${r.id}`).then(() => table.current?.reload(), (e) => message.error(inVietnamese(text(e))))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
