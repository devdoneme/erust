import { useEffect, useState } from 'react';
import { PageContainer, ProTable } from '@ant-design/pro-components';
import { App, Button, Tag, Typography } from 'antd';
import { get, message as text, post, time } from '../../api';
import { finished, INDEXES, inVietnamese, State, type Operation } from '../../operations';

interface Cached { code: string; entries: number; enabled: boolean; seconds?: number }
const CACHES: Record<string, [string, string]> = {
    magento_catalog: ['Danh mục đọc từ Magento', 'Kết quả đọc từ database Magento cũ. Bật bằng MAGENTO_CACHE_SECONDS.'],
    themes: ['Giao diện cửa hàng', 'Các theme đã nạp sẵn. Tự nạp lại khi file theme thay đổi.'],
};

export function Caches() {
    const { message } = App.useApp();
    const [items, setItems] = useState<Cached[]>();
    const reload = () => get<Cached[]>('v1/admin/system/cache').then(setItems, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const flush = async (codes: string[]) => {
        try {
            for (const code of codes) await post(`v1/admin/system/cache/${code}/flush`);
            message.success('Đã xóa bộ nhớ đệm');
        } catch (e) {
            message.error(text(e));
        }
        await reload();
    };
    return (
        <PageContainer title="Bộ nhớ đệm">
            <ProTable<Cached> rowKey="code" search={false} options={false} pagination={false} loading={!items} dataSource={items} scroll={{ x: 'max-content' }}
                toolBarRender={() => [<Button key="all" type="primary" onClick={() => flush(items?.map((c) => c.code) ?? [])}>Xóa tất cả</Button>]}
                columns={[
                    { title: 'Loại', render: (_, c) => <>{CACHES[c.code]?.[0] ?? c.code}<br /><Typography.Text type="secondary">{CACHES[c.code]?.[1]}</Typography.Text></> },
                    { title: 'Đang giữ', align: 'right', dataIndex: 'entries' },
                    { title: 'Trạng thái', render: (_, c) => (c.enabled ? <Tag color="green">Bật{c.seconds ? `, giữ ${c.seconds} giây` : ''}</Tag> : <Tag>Tắt</Tag>) },
                    { title: '', render: (_, c) => <a onClick={() => flush([c.code])}>Xóa</a> },
                ]} />
        </PageContainer>
    );
}

interface Index { code: string; enabled: boolean; entries?: number; waiting: number; last?: Operation }
const ABOUT: Record<string, string> = {
    rule_prices: 'Giá sau khuyến mãi của từng nhóm khách, tính lại mỗi giờ', search_words: 'Để tìm kiếm trong PostgreSQL, tự cập nhật khi lưu sản phẩm',
    meilisearch: 'Máy tìm kiếm và bộ lọc, nhận thay đổi mỗi phút', opensearch: 'Máy tìm kiếm khác, tùy chọn',
};

export function Indexes() {
    const { message } = App.useApp();
    const [items, setItems] = useState<Index[]>();
    const [busy, setBusy] = useState<string[]>([]);
    const reload = () => get<Index[]>('v1/admin/system/indexes').then(setItems, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const run = async (code: string) => {
        setBusy((b) => [...b, code]);
        try {
            const done = await finished(await post<number>(`v1/admin/system/indexes/${code}`));
            if (done.status === 'failed') message.error(inVietnamese(done.errors[0]));
            else message.success(`${INDEXES[code]}: xong`);
        } catch (e) {
            message.error(inVietnamese(text(e)));
        }
        setBusy((b) => b.filter((c) => c !== code));
        await reload();
    };
    return (
        <PageContainer title="Chỉ mục">
            <ProTable<Index> rowKey="code" search={false} options={false} pagination={false} loading={!items} dataSource={items} scroll={{ x: 'max-content' }}
                columns={[
                    { title: 'Chỉ mục', render: (_, i) => <>{INDEXES[i.code]}<br /><Typography.Text type="secondary">{ABOUT[i.code]}</Typography.Text></> },
                    { title: 'Trạng thái', render: (_, i) => (!i.enabled ? <Tag>Không dùng</Tag> : i.waiting ? <Tag color="gold">{i.waiting.toLocaleString('vi-VN')} đang chờ</Tag> : <Tag color="green">Đã cập nhật</Tag>) },
                    { title: 'Số mục', align: 'right', render: (_, i) => i.entries?.toLocaleString('vi-VN') ?? '—' },
                    { title: 'Lần làm lại gần nhất', render: (_, i) => (i.last ? <>{time(i.last.started_at)} <State of={i.last.status} /></> : '—') },
                    { title: '', render: (_, i) => <Button size="small" disabled={!i.enabled} loading={busy.includes(i.code) || i.last?.status === 'running'} onClick={() => run(i.code)}>Làm lại</Button> },
                ]} />
        </PageContainer>
    );
}
