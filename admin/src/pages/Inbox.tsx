import { useRef, useState } from 'react';
import { type ActionType, PageContainer, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space, Tag, Typography } from 'antd';
import { del, get, message as text, put, time } from '../api';
import { storeName, type StoreView } from '../storeviews';

interface Subscriber { id: number; email: string; status: 'subscribed' | 'unsubscribed'; created_at: number | null; customer: string | null }
interface Message { id: number; store_id: number; name: string; email: string; telephone: string; comment: string; created_at: number; handled_at: number | null }

/** Reloads the table after a change, or says why it failed. */
function useChanges() {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const run = (act: Promise<unknown>) => act.then(() => { void table.current?.reload(); }, (e) => { message.error(text(e)); });
    return { table, run, failed: (e: Error) => { message.error(text(e)); } };
}

export function Subscribers() {
    const { table, run, failed } = useChanges();
    return (
        <PageContainer title="Người đăng ký nhận tin" subTitle="erust không tự gửi bản tin; hãy xuất danh sách sang công cụ gửi thư của bạn">
            <ProTable<Subscriber> rowKey="id" actionRef={table} options={{ density: false, setting: false }} pagination={{ defaultPageSize: 20 }} scroll={{ x: 'max-content' }}
                toolBarRender={() => [<Button key="out" href="/admin/api/v1/admin/subscribers/export">Xuất CSV người đang nhận tin</Button>]}
                request={async ({ current: page, pageSize: size, q, status }) => {
                    const found = await get<{ items: Subscriber[]; total: number }>('v1/admin/subscribers', { q, status, page, size });
                    return { data: found.items, total: found.total, success: true };
                }}
                onRequestError={failed}
                columns={[
                    { title: 'Email', dataIndex: 'q', render: (_, s) => s.email },
                    { title: 'Khách hàng', search: false, render: (_, s) => s.customer ?? '—' },
                    { title: 'Đăng ký lúc', search: false, render: (_, s) => time(s.created_at) },
                    {
                        title: 'Trạng thái', dataIndex: 'status', valueType: 'select', valueEnum: { subscribed: { text: 'Đang nhận tin' }, unsubscribed: { text: 'Đã hủy' } },
                        render: (_, s) => (s.status === 'subscribed' ? <Tag color="green">Đang nhận tin</Tag> : <Tag>Đã hủy</Tag>),
                    },
                    {
                        title: '', search: false, render: (_, s) => (
                            <Space>
                                <a onClick={() => run(put(`v1/admin/subscribers/${s.id}`, { status: s.status === 'subscribed' ? 'unsubscribed' : 'subscribed' }))}>{s.status === 'subscribed' ? 'Hủy nhận tin' : 'Nhận tin lại'}</a>
                                <Popconfirm title={`Xóa ${s.email}?`} onConfirm={() => run(del(`v1/admin/subscribers/${s.id}`))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}

export function Messages() {
    const { table, run, failed } = useChanges();
    const [stores, setStores] = useState<StoreView[]>([]);
    return (
        <PageContainer title="Tin nhắn liên hệ">
            <ProTable<Message> rowKey="id" actionRef={table} options={{ density: false, setting: false }} pagination={{ defaultPageSize: 20 }} scroll={{ x: 'max-content' }}
                request={async ({ current: page, pageSize: size, q, status }) => {
                    const found = await get<{ items: Message[]; total: number; stores: StoreView[] }>('v1/admin/messages', { q, status, page, size });
                    setStores(found.stores);
                    return { data: found.items, total: found.total, success: true };
                }}
                onRequestError={failed}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Tên, email, điện thoại, nội dung' } },
                    {
                        title: 'Người gửi', search: false, render: (_, m) => (
                            <>{m.name}<br /><a href={`mailto:${encodeURIComponent(m.email)}`}>{m.email}</a>{m.telephone && <><br /><Typography.Text type="secondary">{m.telephone}</Typography.Text></>}</>
                        ),
                    },
                    { title: 'Nội dung', search: false, width: 440, render: (_, m) => <Typography.Paragraph ellipsis={{ rows: 3, expandable: true, symbol: 'Xem hết' }} style={{ margin: 0, maxWidth: 440, whiteSpace: 'pre-line' }}>{m.comment}</Typography.Paragraph> },
                    { title: 'Cửa hàng', search: false, hidden: stores.length < 2, render: (_, m) => storeName(stores, m.store_id) },
                    { title: 'Lúc', search: false, render: (_, m) => time(m.created_at) },
                    {
                        title: 'Trạng thái', dataIndex: 'status', valueType: 'select', valueEnum: { new: { text: 'Chưa trả lời' }, handled: { text: 'Đã xong' } },
                        render: (_, m) => (m.handled_at ? <Tag color="green">Đã xong</Tag> : <Tag color="orange">Chưa trả lời</Tag>),
                    },
                    {
                        title: '', search: false, render: (_, m) => (
                            <Space>
                                <a onClick={() => run(put(`v1/admin/messages/${m.id}`, { handled: !m.handled_at }))}>{m.handled_at ? 'Mở lại' : 'Đánh dấu xong'}</a>
                                <Popconfirm title="Xóa tin nhắn này?" onConfirm={() => run(del(`v1/admin/messages/${m.id}`))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
