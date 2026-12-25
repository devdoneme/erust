import { PageContainer, ProTable } from '@ant-design/pro-components';
import { Button, Tag, Typography } from 'antd';
import { ACL, get, may, money, time } from '../api';

interface Register { id: number; code: string; name: string; is_active: boolean; open_session_id?: number; stock_location: string; address: string }
interface Shift { id: number; register: string; currency_code: string; opened_by: string; opened_at: number; closed_at?: number; counted_cash?: number; difference?: number }

export default function Pos() {
    return (
        <PageContainer title="Bán tại quầy" extra={[
            <Button key="sell" type="primary" href="/pos" target="_blank">Mở màn hình bán hàng</Button>,
            <Button key="manage" href="/pos/manage" target="_blank">Quản lý quầy và báo cáo</Button>,
        ]}>
            <ProTable<Register> headerTitle="Quầy" rowKey="id" search={false} pagination={false} scroll={{ x: 'max-content' }}
                request={async () => ({ data: await get<Register[]>('rest/pos/registers'), success: true })}
                columns={[
                    { title: 'Mã', dataIndex: 'code' }, { title: 'Tên', dataIndex: 'name' }, { title: 'Địa chỉ', dataIndex: 'address' },
                    { title: 'Kho', dataIndex: 'stock_location' },
                    { title: 'Tình trạng', render: (_, r) => (r.is_active ? <Tag color={r.open_session_id ? 'green' : 'default'}>{r.open_session_id ? 'Đang mở ca' : 'Chưa mở ca'}</Tag> : <Tag>Ngừng dùng</Tag>) },
                ]} />
            {may(ACL.tills) && (
                <ProTable<Shift> style={{ marginTop: 16 }} headerTitle="50 ca gần nhất" rowKey="id" search={false} pagination={{ pageSize: 10 }} scroll={{ x: 'max-content' }}
                    request={async () => ({ data: await get<Shift[]>('rest/pos/sessions'), success: true })}
                    columns={[
                        { title: 'Ca', render: (_, s) => `#${s.id}` }, { title: 'Quầy', dataIndex: 'register' }, { title: 'Người mở', dataIndex: 'opened_by' },
                        { title: 'Mở lúc', render: (_, s) => time(s.opened_at) }, { title: 'Đóng lúc', render: (_, s) => time(s.closed_at) },
                        { title: 'Tiền đếm được', align: 'right', render: (_, s) => (s.counted_cash == null ? '—' : money(s.counted_cash, s.currency_code)) },
                        {
                            title: 'Chênh lệch', align: 'right', render: (_, s) => (s.difference == null ? '—'
                                : <Typography.Text type={s.difference ? 'danger' : undefined}>{money(s.difference, s.currency_code)}</Typography.Text>),
                        },
                    ]} />
            )}
        </PageContainer>
    );
}
