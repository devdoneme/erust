import { useEffect, useState } from 'react';
import { PageContainer, ProTable } from '@ant-design/pro-components';
import { Button, Card, Col, Row, Space, Statistic, Tag, Typography } from 'antd';
import dayjs from 'dayjs';
import { ACL, get, may, money, time } from '../api';

interface Register { id: number; code: string; name: string; is_active: boolean; open_session_id?: number; stock_location: string; address: string }
interface Shift { id: number; register: string; currency_code: string; opened_by: string; opened_at: number; closed_at?: number; counted_cash?: number; difference?: number }
interface Day { name: string; sales_count: number; sales_total: number; net_total: number; currency_code: string }
interface Report { by_day: Day[] }

/// Today's figures, from the same report the manage page shows.
interface Today { count: number; net: number; currency?: string }

export default function Pos() {
    const [registers, setRegisters] = useState<Register[]>([]);
    const [today, setToday] = useState<Today | null>(null);

    useEffect(() => {
        const day = dayjs().format('YYYY-MM-DD');
        get<Register[]>('rest/pos/registers').then(setRegisters).catch(() => setRegisters([]));
        if (may(ACL.tills)) {
            get<Report>('rest/pos/report', { from: day, to: day })
                .then((r) => setToday({
                    count: r.by_day.reduce((sum, d) => sum + d.sales_count, 0),
                    net: r.by_day.reduce((sum, d) => sum + d.net_total, 0),
                    currency: r.by_day[0]?.currency_code,
                }))
                .catch(() => setToday(null));
        }
    }, []);

    const active = registers.filter((r) => r.is_active);
    const open = active.filter((r) => r.open_session_id).length;

    return (
        <PageContainer title="Bán tại quầy" extra={[
            <Button key="sell" type="primary" href="/pos" target="_blank">Mở màn hình bán hàng</Button>,
            <Button key="manage" href="/pos/manage" target="_blank">Quản lý quầy và báo cáo</Button>,
        ]}>
            <Row gutter={16} style={{ marginBottom: 16 }}>
                <Col xs={24} sm={8}>
                    <Card size="small"><Statistic title="Doanh thu thực hôm nay" value={today?.net ?? 0}
                        formatter={(v) => (today ? money(Number(v), today.currency) : '—')} /></Card>
                </Col>
                <Col xs={24} sm={8}>
                    <Card size="small"><Statistic title="Đơn hôm nay" value={today?.count ?? '—'} /></Card>
                </Col>
                <Col xs={24} sm={8}>
                    <Card size="small"><Statistic title="Quầy đang mở ca" value={open} suffix={`/ ${active.length}`} /></Card>
                </Col>
            </Row>
            <Space direction="vertical" size={16} style={{ width: '100%' }}>
                <ProTable<Register> headerTitle="Quầy" rowKey="id" search={false} pagination={false} scroll={{ x: 'max-content' }}
                    request={async () => ({ data: await get<Register[]>('rest/pos/registers'), success: true })}
                    columns={[
                        { title: 'Mã', dataIndex: 'code' }, { title: 'Tên', dataIndex: 'name' },
                        { title: 'Địa chỉ', dataIndex: 'address', render: (_, r) => r.address || <Typography.Text type="secondary">—</Typography.Text> },
                        { title: 'Lấy hàng từ kho', dataIndex: 'stock_location' },
                        {
                            title: 'Tình trạng', render: (_, r) => (r.is_active
                                ? <Tag color={r.open_session_id ? 'green' : 'default'}>{r.open_session_id ? 'Đang mở ca' : 'Chưa mở ca'}</Tag>
                                : <Tag>Ngừng dùng</Tag>),
                        },
                    ]} />
                {may(ACL.tills) && (
                    <ProTable<Shift> headerTitle="50 ca gần nhất" rowKey="id" search={false} pagination={{ pageSize: 10 }} scroll={{ x: 'max-content' }}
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
            </Space>
        </PageContainer>
    );
}
