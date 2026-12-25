import { useEffect, useRef, useState } from 'react';
import { type ActionType, ModalForm, PageContainer, ProFormSelect, ProFormText, ProFormTextArea, ProTable } from '@ant-design/pro-components';
import { App, Badge, Button, Popconfirm, Space, Tag, Typography } from 'antd';
import { del, get, message as text, post, put, time } from '../../api';

interface Notice { id: number; severity: 1 | 2 | 3 | 4; title: string; description: string; times: number; created_at: number; is_read: boolean }
const SEVERITY = { 1: <Tag color="red">Nghiêm trọng</Tag>, 2: <Tag color="orange">Quan trọng</Tag>, 3: <Tag color="gold">Nhẹ</Tag>, 4: <Tag>Thông tin</Tag> };
/** Told to the bell in the header. */
export const NOTICES_READ = 'erust:notices';

export function Notices() {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const act = (work: Promise<unknown>) => work.then(() => {
        table.current?.reload();
        window.dispatchEvent(new Event(NOTICES_READ));
    }, (e) => message.error(text(e)));
    return (
        <PageContainer title="Thông báo">
            <ProTable<Notice> actionRef={table} rowKey="id" search={false} locale={{ emptyText: 'Không có thông báo nào' }}
                toolBarRender={() => [<Button key="all" onClick={() => act(post('v1/admin/system/notices/read'))}>Đánh dấu đã đọc tất cả</Button>]}
                request={async ({ current, pageSize }) => {
                    const found = await get<{ items: Notice[]; total: number }>('v1/admin/system/notices', { page: current, size: pageSize });
                    return { data: found.items, total: found.total, success: true };
                }}
                columns={[
                    { title: 'Mức độ', width: 130, render: (_, n) => SEVERITY[n.severity] },
                    {
                        title: 'Nội dung', render: (_, n) => (
                            <>
                                {!n.is_read && <Badge status="processing" style={{ marginRight: 8 }} />}
                                <Typography.Text strong={!n.is_read}>{n.title}</Typography.Text>{n.times > 1 && ` (${n.times} lần)`}
                                <Typography.Paragraph type="secondary" ellipsis={{ rows: 3, expandable: true, symbol: 'Xem thêm' }} style={{ margin: 0, whiteSpace: 'pre-line' }}>{n.description}</Typography.Paragraph>
                            </>
                        ),
                    },
                    { title: 'Lúc', width: 150, render: (_, n) => time(n.created_at) },
                    {
                        title: '', width: 130, render: (_, n) => (
                            <Space>
                                {!n.is_read && <a onClick={() => act(post('v1/admin/system/notices/read', { ids: [n.id] }))}>Đã đọc</a>}
                                <a onClick={() => act(del(`v1/admin/system/notices/${n.id}`))}>Xóa</a>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}

interface Variable { code: string; store_id: number; name: string; value: string }

export function Variables() {
    const { message } = App.useApp();
    const [items, setItems] = useState<Variable[]>();
    const reload = () => get<Variable[]>('rest/variables').then(setItems, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const form = (item?: Variable) => (
        <ModalForm<Variable> key="form" title={item ? `Sửa ${item.code}` : 'Thêm biến'} width={520} modalProps={{ destroyOnHidden: true }} initialValues={item} trigger={item ? <a>Sửa</a> : <Button type="primary">Thêm biến</Button>}
            onFinish={async (v) => {
                try {
                    await post('rest/variables', { variable: { code: item?.code ?? v.code, name: v.name, value: v.value ?? '' } });
                    await reload();
                    return true;
                } catch (e) {
                    message.error(text(e));
                    return false;
                }
            }}>
            <ProFormText name="code" label="Mã" disabled={!!item} rules={[{ required: true, pattern: /^[A-Za-z0-9_-]{1,100}$/, message: 'Chữ không dấu, số, - hoặc _' }]} />
            <ProFormText name="name" label="Tên" rules={[{ required: true }]} />
            <ProFormTextArea name="value" label="Giá trị" />
        </ModalForm>
    );
    return (
        <PageContainer title="Biến tùy chỉnh" subTitle="Dùng trong trang và khối nội dung">
            <ProTable<Variable> rowKey={(v) => v.code + v.store_id} search={false} options={false} pagination={false} loading={!items} dataSource={items} toolBarRender={() => [form()]}
                columns={[
                    { title: 'Mã', render: (_, v) => <Typography.Text code copyable={{ text: `{{customVar code=${v.code}}}` }}>{v.code}</Typography.Text> },
                    { title: 'Tên', dataIndex: 'name' }, { title: 'Giá trị', dataIndex: 'value', ellipsis: true },
                    { title: 'Áp dụng', render: (_, v) => (v.store_id === 0 ? 'Tất cả cửa hàng' : `Cửa hàng #${v.store_id}`) },
                    {
                        title: '', render: (_, v) => (
                            <Space>
                                {v.store_id === 0 && form(v)}
                                <Popconfirm title={`Xóa biến ${v.code}?`} onConfirm={() => del(`rest/variables/${v.code}/${v.store_id}`).then(reload, (e) => message.error(text(e)))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}

interface Group { id: number; store_id: number; words: string[] }
interface Search { stores: { id: number; name: string }[]; synonyms: Group[] }

export function Synonyms() {
    const { message } = App.useApp();
    const [found, setFound] = useState<Search>();
    const reload = () => get<Search>('v1/admin/system/search').then(setFound, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const stores = [{ value: 0, label: 'Tất cả cửa hàng' }, ...(found?.stores ?? []).map((s) => ({ value: s.id, label: s.name }))];
    const form = (item?: Group) => (
        <ModalForm<Group> key="form" title={item ? 'Sửa nhóm từ' : 'Thêm nhóm từ'} width={480} modalProps={{ destroyOnHidden: true }} initialValues={item ?? { store_id: 0, words: [] }} trigger={item ? <a>Sửa</a> : <Button type="primary">Thêm nhóm từ</Button>}
            onFinish={async (v) => {
                try {
                    await (item ? put(`v1/admin/system/search/synonyms/${item.id}`, v) : post('v1/admin/system/search/synonyms', v));
                    await reload();
                    return true;
                } catch (e) {
                    message.error(text(e));
                    return false;
                }
            }}>
            <ProFormSelect name="words" label="Các từ cùng nghĩa" mode="tags" fieldProps={{ tokenSeparators: [','], open: false }} placeholder="điện thoại, phone, smartphone" extra="Gõ dấu phẩy hoặc Enter sau mỗi từ"
                rules={[{ required: true, type: 'array', min: 2, max: 20, message: 'Cần 2 đến 20 từ' }]} />
            <ProFormSelect name="store_id" label="Áp dụng" allowClear={false} options={stores} />
        </ModalForm>
    );
    return (
        <PageContainer title="Từ đồng nghĩa khi tìm kiếm" subTitle="Khách tìm một từ sẽ thấy cả sản phẩm có từ cùng nhóm">
            <ProTable<Group> rowKey="id" search={false} options={false} pagination={false} loading={!found} dataSource={found?.synonyms} toolBarRender={() => [form()]}
                columns={[
                    { title: 'Các từ', render: (_, g) => <Space wrap size={[0, 4]}>{g.words.map((w) => <Tag key={w}>{w}</Tag>)}</Space> },
                    { title: 'Áp dụng', render: (_, g) => stores.find((s) => s.value === g.store_id)?.label },
                    {
                        title: '', render: (_, g) => (
                            <Space>
                                {form(g)}
                                <Popconfirm title="Xóa nhóm từ này?" onConfirm={() => del(`v1/admin/system/search/synonyms/${g.id}`).then(reload, (e) => message.error(text(e)))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
