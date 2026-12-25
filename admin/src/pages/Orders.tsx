import { PageContainer, ProTable } from '@ant-design/pro-components';
import { Input } from 'antd';
import { Link, useNavigate, useSearchParams } from 'react-router-dom';
import { get, money, ORDER_STATUS, time } from '../api';

interface Row { entity_id: number; status: string; customer_email: string; grand_total: number; order_currency_code: string; created_at: number }

export default function Orders() {
    const navigate = useNavigate();
    const [params] = useSearchParams();
    return (
        <PageContainer title="Đơn hàng">
            <ProTable<Row>
                rowKey="entity_id"
                scroll={{ x: 'max-content' }}
                form={{ initialValues: { status: params.get('status') ?? undefined } }}
                toolBarRender={() => [
                    <Input.Search key="id" placeholder="Mở theo mã đơn" inputMode="numeric" style={{ width: 200 }}
                        onSearch={(id) => /^\d+$/.test(id.trim()) && navigate(`/sales/orders/${id.trim()}`)} />,
                ]}
                request={async ({ current, pageSize, status, customer_email, from, to }) => {
                    const found = await get<{ items: Row[]; total_count: number }>('rest/orders', {
                        currentPage: current, pageSize, status, customer_email, from, to,
                    });
                    return { data: found.items, total: found.total_count, success: true };
                }}
                columns={[
                    { title: 'Mã đơn', dataIndex: 'entity_id', search: false, render: (_, r) => <Link to={`/sales/orders/${r.entity_id}`}>#{r.entity_id}</Link> },
                    { title: 'Ngày đặt', dataIndex: 'created_at', search: false, render: (_, r) => time(r.created_at) },
                    {
                        title: 'Ngày đặt', dataIndex: 'day', valueType: 'dateRange', hideInTable: true,
                        search: { transform: ([from, to]) => ({ from, to }) },
                    },
                    { title: 'Email khách', dataIndex: 'customer_email' },
                    { title: 'Trạng thái', dataIndex: 'status', valueEnum: ORDER_STATUS },
                    { title: 'Tổng tiền', dataIndex: 'grand_total', search: false, align: 'right', render: (_, r) => money(r.grand_total, r.order_currency_code) },
                ]}
            />
        </PageContainer>
    );
}
