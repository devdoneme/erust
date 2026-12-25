import { useRef, useState } from 'react';
import { type ActionType, ModalForm, PageContainer, ProFormSwitch, ProFormText, ProFormTextArea, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space, Tag, Typography } from 'antd';
import { del, get, message as text, post, put } from '../api';
import { inVietnamese } from '../operations';
import { StoreField, storeName, type StoreView } from '../storeviews';

interface Text { id: number; identifier: string; store_id: number; title: string; content: string; is_active: boolean }

const KINDS = {
    pages: { title: 'Trang nội dung', one: 'trang', about: 'Mỗi trang có địa chỉ /page/mã-trang' },
    blocks: { title: 'Khối nội dung', one: 'khối', about: 'Đoạn nội dung dùng lại, lấy qua API theo mã' },
};

/** Pages and blocks have the same parts. */
export default function Texts({ kind }: { kind: keyof typeof KINDS }) {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [stores, setStores] = useState<StoreView[]>([]);
    const about = KINDS[kind];
    const form = (t?: Text) => (
        <ModalForm<Omit<Text, 'id'>> key="form" title={`${t ? 'Sửa' : 'Thêm'} ${about.one}`} width={720} modalProps={{ destroyOnHidden: true, mask: { closable: false } }}
            initialValues={t ?? { is_active: true, store_id: 0 }} trigger={t ? <a>Sửa</a> : <Button type="primary">Thêm {about.one}</Button>}
            onFinish={async (v) => {
                const body = { identifier: v.identifier, title: v.title, content: v.content ?? '', is_active: v.is_active, store_id: v.store_id };
                try {
                    await (t ? put(`v1/admin/cms/${kind}/${t.id}`, body) : post(`v1/admin/cms/${kind}`, body));
                    void table.current?.reload();
                    return true;
                } catch (e) {
                    message.error(inVietnamese(text(e)));
                    return false;
                }
            }}>
            <ProFormText name="title" label="Tiêu đề" rules={[{ required: true, whitespace: true }]} />
            <ProFormText name="identifier" label="Mã" fieldProps={{ prefix: kind === 'pages' ? '/page/' : undefined }}
                rules={[{ required: true, pattern: /^[A-Za-z0-9_-]{1,100}$/, message: 'Chỉ dùng chữ không dấu, số, - và _' }]} />
            <StoreField stores={stores} />
            <ProFormTextArea name="content" label="Nội dung" fieldProps={{ autoSize: { minRows: 10, maxRows: 24 } }}
                extra={<>Chữ thường, giữ nguyên chỗ xuống dòng; thẻ HTML hiện ra như chữ. Chèn biến tùy chỉnh bằng <Typography.Text code>{'{{customVar code=mã}}'}</Typography.Text>.</>} />
            <ProFormSwitch name="is_active" label="Đang hiện" />
        </ModalForm>
    );
    return (
        <PageContainer title={about.title} subTitle={about.about}>
            <ProTable<Text> rowKey="id" actionRef={table} options={{ density: false, setting: false, search: { placeholder: 'Mã, tiêu đề hoặc nội dung' } }} search={false} pagination={{ defaultPageSize: 20 }} scroll={{ x: 'max-content' }}
                toolBarRender={() => [form()]}
                request={async ({ current: page, pageSize: size, keyword: q }) => {
                    const found = await get<{ items: Text[]; total: number; stores: StoreView[] }>(`v1/admin/cms/${kind}`, { q, page, size });
                    setStores(found.stores);
                    return { data: found.items, total: found.total, success: true };
                }}
                onRequestError={(e) => message.error(text(e))}
                columns={[
                    { title: 'Tiêu đề', dataIndex: 'title' },
                    { title: 'Mã', render: (_, t) => <Typography.Text code>{t.identifier}</Typography.Text> },
                    { title: 'Cửa hàng', hidden: stores.length < 2, render: (_, t) => storeName(stores, t.store_id) },
                    { title: 'Trạng thái', render: (_, t) => (t.is_active ? <Tag color="green">Đang hiện</Tag> : <Tag>Đang ẩn</Tag>) },
                    {
                        title: '', render: (_, t) => (
                            <Space>
                                {form(t)}
                                {kind === 'pages' && t.is_active && <a href={`/page/${t.identifier}`} target="_blank" rel="noreferrer">Xem</a>}
                                <Popconfirm title={`Xóa ${about.one} ${t.title}?`} onConfirm={() => del(`v1/admin/cms/${kind}/${t.id}`).then(() => table.current?.reload(), (e) => message.error(inVietnamese(text(e))))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
