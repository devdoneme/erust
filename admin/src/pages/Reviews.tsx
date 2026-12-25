import { useRef, useState } from 'react';
import { type ActionType, PageContainer, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Rate, Space, Tag, Typography } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, del, get, may, message as text, put } from '../api';
import { inVietnamese } from '../operations';

interface Review { id: number; product_id: number; sku: string; product: string; nickname: string; title: string; detail: string; rating: number; status: Status }
type Status = 'pending' | 'approved' | 'rejected';

const STATUS: Record<Status, { text: string; color: string }> = {
    pending: { text: 'Chờ duyệt', color: 'orange' }, approved: { text: 'Đang hiện', color: 'green' }, rejected: { text: 'Đã từ chối', color: 'default' },
};

export default function Reviews() {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [busy, setBusy] = useState(false);
    const each = async (ids: number[], act: (id: number) => Promise<unknown>) => {
        setBusy(true);
        try {
            for (const id of ids) await act(id);
        } catch (e) {
            message.error(inVietnamese(text(e)));
        }
        setBusy(false);
        table.current?.clearSelected?.();
        void table.current?.reload();
    };
    const judge = (ids: number[], status: Status) => each(ids, (id) => put(`v1/admin/reviews/${id}`, { status }));
    const remove = (ids: number[]) => each(ids, (id) => del(`v1/admin/reviews/${id}`));
    return (
        <PageContainer title="Đánh giá" subTitle="Khách chỉ thấy đánh giá đã duyệt">
            <ProTable<Review> rowKey="id" actionRef={table} rowSelection={{}} options={{ density: false, setting: false }} pagination={{ defaultPageSize: 20 }} scroll={{ x: 'max-content' }}
                request={async ({ current: page, pageSize: size, q, status }) => {
                    const found = await get<{ items: Review[]; total: number }>('v1/admin/reviews', { q, status, page, size });
                    return { data: found.items, total: found.total, success: true };
                }}
                onRequestError={(e) => message.error(text(e))}
                tableAlertOptionRender={({ selectedRowKeys }) => {
                    const ids = selectedRowKeys.map(Number);
                    return (
                        <Space>
                            <Button size="small" type="primary" loading={busy} onClick={() => judge(ids, 'approved')}>Duyệt</Button>
                            <Button size="small" loading={busy} onClick={() => judge(ids, 'rejected')}>Từ chối</Button>
                            <Popconfirm title={`Xóa ${ids.length} đánh giá?`} onConfirm={() => remove(ids)}><Button size="small" danger loading={busy}>Xóa</Button></Popconfirm>
                        </Space>
                    );
                }}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Nội dung, người viết, sản phẩm' } },
                    {
                        title: 'Đánh giá', dataIndex: 'title', search: false, width: 420, render: (_, r) => (
                            <div style={{ maxWidth: 420, whiteSpace: 'normal' }}>
                                <Rate disabled value={r.rating} style={{ fontSize: 13 }} /> <Typography.Text strong>{r.title}</Typography.Text>
                                <Typography.Paragraph type="secondary" ellipsis={{ rows: 2, expandable: true, symbol: 'Xem hết' }} style={{ margin: 0, whiteSpace: 'pre-line' }}>{r.detail}</Typography.Paragraph>
                            </div>
                        ),
                    },
                    { title: 'Người viết', dataIndex: 'nickname', search: false },
                    { title: 'Sản phẩm', search: false, render: (_, r) => <>{may(ACL.products) ? <Link to={`/catalog/products/${r.product_id}`}>{r.product}</Link> : r.product}<br /><Typography.Text type="secondary">{r.sku}</Typography.Text></> },
                    {
                        title: 'Trạng thái', dataIndex: 'status', valueType: 'select', valueEnum: Object.fromEntries(Object.entries(STATUS).map(([k, v]) => [k, { text: v.text }])),
                        render: (_, r) => <Tag color={STATUS[r.status].color}>{STATUS[r.status].text}</Tag>,
                    },
                    {
                        title: '', search: false, render: (_, r) => (
                            <Space>
                                {r.status !== 'approved' && <a onClick={() => judge([r.id], 'approved')}>Duyệt</a>}
                                {r.status !== 'rejected' && <a onClick={() => judge([r.id], 'rejected')}>{r.status === 'approved' ? 'Ẩn' : 'Từ chối'}</a>}
                                <Popconfirm title="Xóa đánh giá này?" onConfirm={() => remove([r.id])}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
