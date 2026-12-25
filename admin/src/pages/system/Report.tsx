import { useEffect, useState } from 'react';
import { PageContainer, ProCard } from '@ant-design/pro-components';
import { Alert, Button, Descriptions, Space, Spin, Table, Tag } from 'antd';
import { get, message as text, time } from '../../api';

interface Found {
    created_at: number;
    application: { version: string; build: string; system: string; modules: string; mail: string };
    services: { scheduler: boolean; inventory_worker: boolean; redis_set: boolean; meilisearch_set: boolean; opensearch_set: boolean; magento_database_set: boolean };
    database: { version: string; bytes: number; connections: number; started_at: number };
    counts: Record<string, number>;
    tables: { name: string; rows: number; bytes: number }[];
}
const COUNTS: Record<string, string> = {
    products: 'Sản phẩm', categories: 'Danh mục', customers: 'Khách hàng', orders: 'Đơn hàng', stores: 'Cửa hàng', admins: 'Tài khoản quản trị',
    search_queue: 'Chờ lập chỉ mục', events_pending: 'Sự kiện đang chờ', webhooks_failed: 'Webhook bị lỗi',
};
const size = (bytes: number) => (bytes >= 1 << 20 ? `${(bytes / (1 << 20)).toFixed(1)} MB` : `${Math.ceil(bytes / 1024)} KB`);

export default function Report() {
    const [found, setFound] = useState<Found>();
    const [error, setError] = useState('');
    const load = () => { setFound(undefined); get<Found>('v1/admin/system/report').then(setFound, (e) => setError(text(e))); };
    useEffect(load, []);
    if (error) return <PageContainer title="Báo cáo hệ thống"><Alert type="error" title={error} /></PageContainer>;
    if (!found) return <Spin style={{ display: 'block', margin: '80px auto' }} />;
    const { application: a, services: s, database: d } = found;
    const running = (on: boolean, command: string) => (on ? <Tag color="green">Đang chạy</Tag> : <Tag color="red">Không chạy (erust {command})</Tag>);
    const set = (on: boolean) => (on ? <Tag color="green">Có dùng</Tag> : <Tag>Không dùng</Tag>);
    const save = () => {
        const url = URL.createObjectURL(new Blob([JSON.stringify(found, null, 2)], { type: 'application/json' }));
        Object.assign(document.createElement('a'), { href: url, download: 'bao-cao-he-thong.json' }).click();
        URL.revokeObjectURL(url);
    };
    return (
        <PageContainer title="Báo cáo hệ thống" subTitle={time(found.created_at)} extra={<Space><Button onClick={load}>Làm mới</Button><Button type="primary" onClick={save}>Tải về</Button></Space>}>
            <Space orientation="vertical" size="middle" style={{ width: '100%' }}>
                <ProCard title="Ứng dụng"><Descriptions column={{ xs: 1, md: 2 }} items={[
                    { key: 1, label: 'Phiên bản', children: `${a.version} (${a.build})` }, { key: 2, label: 'Hệ điều hành', children: a.system },
                    { key: 3, label: 'Module', children: a.modules || '—' }, { key: 4, label: 'Gửi email', children: a.mail || '—' },
                    { key: 5, label: 'Bộ chạy định kỳ', children: running(s.scheduler, 'schedule:work') }, { key: 6, label: 'Bộ đồng bộ kho', children: running(s.inventory_worker, 'inventory:work') },
                    { key: 7, label: 'Redis', children: set(s.redis_set) }, { key: 8, label: 'Meilisearch', children: set(s.meilisearch_set) },
                    { key: 9, label: 'OpenSearch', children: set(s.opensearch_set) }, { key: 10, label: 'Database Magento cũ', children: set(s.magento_database_set) },
                ]} /></ProCard>
                <ProCard title="Số lượng"><Descriptions column={{ xs: 1, md: 3 }} items={Object.entries(found.counts).map(([key, n]) => ({ key, label: COUNTS[key] ?? key, children: n.toLocaleString('vi-VN') }))} /></ProCard>
                <ProCard title="Database"><Descriptions column={{ xs: 1, md: 2 }} items={[
                    { key: 1, label: 'PostgreSQL', children: d.version }, { key: 2, label: 'Dung lượng', children: size(d.bytes) },
                    { key: 3, label: 'Kết nối', children: d.connections }, { key: 4, label: 'Chạy từ', children: time(d.started_at) },
                ]} />
                    <Table size="small" rowKey="name" pagination={false} dataSource={found.tables} scroll={{ x: true }} columns={[
                        { title: 'Bảng lớn nhất', dataIndex: 'name' }, { title: 'Số dòng (ước tính)', align: 'right', render: (_, t) => t.rows.toLocaleString('vi-VN') }, { title: 'Dung lượng', align: 'right', render: (_, t) => size(t.bytes) },
                    ]} />
                </ProCard>
            </Space>
        </PageContainer>
    );
}
