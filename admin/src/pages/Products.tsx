import { PageContainer, ProTable } from '@ant-design/pro-components';
import { PlusOutlined } from '@ant-design/icons';
import { Button, Typography } from 'antd';
import { Link, useNavigate } from 'react-router-dom';
import { get, money, PRODUCT_STATUS } from '../api';
import { categoryOptions } from '../categories';

interface Row { id: number; sku: string; name: string; type: string; price: number; status: string; category?: string; qty: number; variants: number }

const TYPES: Record<string, string> = {
    simple: 'Đơn', configurable: 'Có biến thể', bundle: 'Combo', grouped: 'Nhóm', virtual: 'Dịch vụ', downloadable: 'Tải về',
};

export default function Products() {
    const navigate = useNavigate();
    return (
        <PageContainer title="Sản phẩm">
            <ProTable<Row>
                rowKey="id"
                scroll={{ x: 'max-content' }}
                toolBarRender={() => [<Button key="new" type="primary" icon={<PlusOutlined />} onClick={() => navigate('/products/new')}>Thêm sản phẩm</Button>]}
                request={async ({ current, pageSize, q, status, category_id }) => {
                    const found = await get<{ items: Row[]; total: number }>('v1/admin/products', { page: current, size: pageSize, q, status, category_id });
                    return { data: found.items, total: found.total, success: true };
                }}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Tên, SKU hoặc mã vạch' } },
                    {
                        title: 'Sản phẩm', dataIndex: 'name', search: false,
                        render: (_, r) => <><Link to={`/products/${r.id}`}>{r.name}</Link><br /><Typography.Text type="secondary">{r.sku}</Typography.Text></>,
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
