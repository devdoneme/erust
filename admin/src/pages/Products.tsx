import { PageContainer, ProTable } from '@ant-design/pro-components';
import { PictureOutlined, PlusOutlined } from '@ant-design/icons';
import { App, Avatar, Button, Space, Typography } from 'antd';
import { Link, useNavigate } from 'react-router-dom';
import { useRef, useState } from 'react';
import type { ActionType } from '@ant-design/pro-components';
import { get, message as text, money, post, PRODUCT_STATUS } from '../api';
import { finished } from '../operations';
import { categoryOptions } from '../categories';

interface Row { id: number; sku: string; name: string; type: string; price: number; status: string; category?: string; qty: number; variants: number; image: { url: string } | null }

const TYPES: Record<string, string> = {
    simple: 'Đơn', configurable: 'Có biến thể', bundle: 'Combo', grouped: 'Nhóm', virtual: 'Dịch vụ', downloadable: 'Tải về',
};

export default function Products() {
    const navigate = useNavigate();
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [busy, setBusy] = useState(false);
    const setStatus = async (ids: React.Key[], status: string) => {
        setBusy(true);
        try {
            const done = await finished(await post<number>('v1/admin/system/products', { ids, status }));
            if (done.status === 'failed') throw new Error(done.errors[0]);
            message.success(`Đã đổi trạng thái ${done.updated} sản phẩm`);
            table.current?.clearSelected?.();
            table.current?.reload();
        } catch (e) {
            message.error(text(e));
        }
        setBusy(false);
    };
    return (
        <PageContainer title="Sản phẩm">
            <ProTable<Row>
                rowKey="id"
                actionRef={table}
                rowSelection={{}}
                tableAlertOptionRender={({ selectedRowKeys }) => Object.entries(PRODUCT_STATUS).map(([status, { text: label }]) => (
                    <Button key={status} type="link" size="small" disabled={busy} onClick={() => setStatus(selectedRowKeys, status)}>Chuyển sang “{label}”</Button>
                ))}
                scroll={{ x: 'max-content' }}
                toolBarRender={() => [<Button key="new" type="primary" icon={<PlusOutlined />} onClick={() => navigate('/catalog/products/new')}>Thêm sản phẩm</Button>]}
                request={async ({ current, pageSize, q, status, category_id }) => {
                    const found = await get<{ items: Row[]; total: number }>('v1/admin/products', { page: current, size: pageSize, q, status, category_id });
                    return { data: found.items, total: found.total, success: true };
                }}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Tên, SKU hoặc mã vạch' } },
                    {
                        title: 'Sản phẩm', dataIndex: 'name', search: false,
                        render: (_, r) => (
                            <Space>
                                <Avatar shape="square" size={44} src={r.image?.url} icon={<PictureOutlined />} alt="" />
                                <div><Link to={`/catalog/products/${r.id}`}>{r.name}</Link><br /><Typography.Text type="secondary">{r.sku}</Typography.Text></div>
                            </Space>
                        ),
                    },
                    { title: 'Loại', dataIndex: 'type', search: false, render: (_, r) => (r.variants ? `${r.variants} biến thể` : TYPES[r.type] ?? r.type) },
                    { title: 'Danh mục', dataIndex: 'category_id', valueType: 'select', request: categoryOptions, fieldProps: { showSearch: { optionFilterProp: 'label' } }, render: (_, r) => r.category ?? '—' },
                    { title: 'Trạng thái', dataIndex: 'status', valueEnum: PRODUCT_STATUS },
                    { title: 'Giá', dataIndex: 'price', search: false, align: 'right', render: (_, r) => (r.type === 'configurable' ? `từ ${money(r.price)}` : money(r.price)) },
                    { title: 'Bán online được', dataIndex: 'qty', search: false, align: 'right' },
                ]}
            />
        </PageContainer>
    );
}
