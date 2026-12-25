import { useEffect, useRef, useState } from 'react';
import {
    type ActionType, ModalForm, PageContainer, ProFormDependency, ProFormDigit, ProFormRadio, ProFormSelect, ProFormText, ProTable,
} from '@ant-design/pro-components';
import { App, Space, Tag, Typography } from 'antd';
import { useSearchParams } from 'react-router-dom';
import { CHANNELS, get, message as text, post, put, time } from '../api';

interface Row { sku: string; name: string; qty: Record<string, number>; held: Record<string, number> }
interface Place { code: string; name: string }
interface Level { location: string; on_hand: number; committed: number; reserved: number; safety_stock: number; available_pos: number; available_online: number }
interface Moved { sku: string; name: string; from?: string; to?: string; qty: number; reason: string; username: string; created_at: number }
interface Oversold { kind: string; sku: string; channel: string; order: string; quantity: number; created_at: number }

function Levels({ places }: { places: Place[] }) {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [version, setVersion] = useState(0);
    const options = places.map((p) => ({ value: p.code, label: p.name }));
    async function run(work: () => Promise<unknown>) {
        try {
            await work();
            message.success('Đã cập nhật tồn kho');
            setVersion((v) => v + 1);
            table.current?.reload();
            return true;
        } catch (e) {
            message.error(text(e));
            return false;
        }
    }
    return (
        <ProTable<Row>
            actionRef={table}
            rowKey="sku"
            scroll={{ x: 'max-content' }}
            pagination={{ pageSize: 20 }}
            headerTitle="Tối đa 100 sản phẩm; tìm để thu hẹp"
            request={async ({ q }) => ({ data: await get<Row[]>('rest/pos/stock', { q }), success: true })}
            expandable={{ expandedRowRender: (r) => <LevelDetail key={version} sku={r.sku} places={places} saved={() => table.current?.reload()} /> }}
            columns={[
                { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Tên, SKU hoặc mã vạch' } },
                { title: 'SKU', dataIndex: 'sku', search: false },
                { title: 'Sản phẩm', dataIndex: 'name', search: false },
                ...places.map((p) => ({
                    title: p.name, key: p.code, search: false as const, align: 'right' as const,
                    render: (_: unknown, r: Row) => (
                        <>{r.qty[p.code]}{r.held[p.code] > 0 && <Typography.Text type="secondary"> (giữ {r.held[p.code]})</Typography.Text>}</>
                    ),
                })),
                {
                    title: 'Thao tác', search: false, render: (_, r) => (
                        <Space>
                            <ModalForm title={`Nhập / chuyển / xuất — ${r.sku}`} width={480} trigger={<a>Nhập, chuyển</a>} modalProps={{ destroyOnHidden: true }}
                                initialValues={{ kind: 'in', to: 'web' }}
                                onFinish={(v) => run(() => post('rest/pos/stock/moves', {
                                    from: v.kind === 'in' ? null : v.from, to: v.kind === 'out' ? null : v.to, items: [{ sku: r.sku, qty: v.qty }], reason: v.reason,
                                }))}>
                                <ProFormRadio.Group name="kind" options={[{ value: 'in', label: 'Nhập kho' }, { value: 'move', label: 'Chuyển kho' }, { value: 'out', label: 'Xuất bỏ' }]} />
                                <ProFormDependency name={['kind']}>
                                    {({ kind }: { kind?: string }) => (
                                        <>
                                            {kind !== 'in' && <ProFormSelect name="from" label="Từ kho" options={options} rules={[{ required: true }]} />}
                                            {kind !== 'out' && <ProFormSelect name="to" label="Đến kho" options={options} rules={[{ required: true }]} />}
                                        </>
                                    )}
                                </ProFormDependency>
                                <ProFormDigit name="qty" label="Số lượng" min={1} fieldProps={{ precision: 0 }} rules={[{ required: true }]} />
                                <ProFormText name="reason" label="Lý do" rules={[{ required: true }]} />
                            </ModalForm>
                            <ModalForm title={`Kiểm kê — ${r.sku}`} width={480} trigger={<a>Kiểm kê</a>} modalProps={{ destroyOnHidden: true }}
                                initialValues={{ location: 'web', reason: 'Kiểm kê' }}
                                onFinish={(v) => run(() => post('rest/pos/stock/counts', { location: v.location, items: [{ sku: r.sku, qty: v.qty }], reason: v.reason }))}>
                                <ProFormSelect name="location" label="Kho" options={options} rules={[{ required: true }]} />
                                <ProFormDigit name="qty" label="Số đếm được" min={0} fieldProps={{ precision: 0 }} rules={[{ required: true }]} />
                                <ProFormText name="reason" label="Lý do" rules={[{ required: true }]} />
                            </ModalForm>
                        </Space>
                    ),
                },
            ]}
        />
    );
}

function LevelDetail({ sku, places, saved }: { sku: string; places: Place[]; saved: () => void }) {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const path = `v1/inventory/levels/${encodeURIComponent(sku)}`;
    return (
        <ProTable<Level> actionRef={table} rowKey="location" search={false} options={false} pagination={false} scroll={{ x: 'max-content' }}
            request={async () => ({ data: await get<Level[]>(path), success: true })}
            columns={[
                { title: 'Kho', render: (_, l) => places.find((p) => p.code === l.location)?.name ?? l.location },
                { title: 'Thực có', dataIndex: 'on_hand' },
                { title: 'Đã bán, chưa giao', dataIndex: 'committed' },
                { title: 'Đang giữ trong giỏ', dataIndex: 'reserved' },
                {
                    title: 'Tồn an toàn', render: (_, l) => (
                        <ModalForm title={`Tồn an toàn — ${sku}`} width={400} trigger={<a>{l.safety_stock} (sửa)</a>} initialValues={{ qty: l.safety_stock }} modalProps={{ destroyOnHidden: true }}
                            onFinish={async ({ qty }) => {
                                try {
                                    await put(`${path}/safety-stock`, { location: l.location, qty });
                                    table.current?.reload();
                                    saved();
                                    return true;
                                } catch (e) {
                                    message.error(text(e));
                                    return false;
                                }
                            }}>
                            <ProFormDigit name="qty" label="Giữ lại, không bán online" min={0} fieldProps={{ precision: 0 }} rules={[{ required: true }]} />
                        </ModalForm>
                    ),
                },
                { title: 'Bán tại quầy được', dataIndex: 'available_pos' },
                { title: 'Bán online được', dataIndex: 'available_online' },
            ]} />
    );
}

export default function Stock() {
    const [params, setParams] = useSearchParams();
    const [places, setPlaces] = useState<Place[]>();
    const { message } = App.useApp();
    const tab = params.get('tab') ?? 'levels';
    useEffect(() => { get<Place[]>('rest/pos/locations').then(setPlaces, (e) => message.error(text(e))); }, []);
    const place = (code?: string) => places?.find((p) => p.code === code)?.name ?? code;
    return (
        <PageContainer title="Tồn kho" tabActiveKey={tab} onTabChange={(key) => setParams({ tab: key })}
            tabList={[{ key: 'levels', tab: 'Tồn theo kho' }, { key: 'alerts', tab: 'Bán vượt' }, { key: 'moves', tab: 'Lịch sử' }]}>
            {tab === 'levels' && places && <Levels places={places} />}
            {tab === 'alerts' && (
                <ProTable<Oversold> key="alerts" search={false} rowKey={(r) => `${r.channel}${r.order}${r.sku}`} scroll={{ x: 'max-content' }}
                    headerTitle="Sàn đã bán nhưng kho không đủ; tự hết khi hàng về hoặc đơn hủy"
                    request={async () => ({ data: await get<Oversold[]>('v1/inventory/alerts'), success: true })}
                    columns={[
                        { title: 'Lúc', render: (_, r) => time(r.created_at) },
                        { title: 'SKU', dataIndex: 'sku' },
                        { title: 'Kênh', render: (_, r) => CHANNELS[r.channel] ?? r.channel },
                        { title: 'Đơn trên sàn', dataIndex: 'order' },
                        { title: 'Thiếu', render: (_, r) => <Tag color="red">{r.quantity}</Tag> },
                    ]} />
            )}
            {tab === 'moves' && (
                <ProTable<Moved> key="moves" search={false} rowKey={(r, i) => `${r.created_at}${r.sku}${i}`} scroll={{ x: 'max-content' }}
                    headerTitle="100 lần nhập, chuyển, kiểm kê gần nhất"
                    request={async () => ({ data: await get<Moved[]>('rest/pos/stock/moves'), success: true })}
                    columns={[
                        { title: 'Lúc', render: (_, r) => time(r.created_at) },
                        { title: 'SKU', dataIndex: 'sku' },
                        { title: 'Sản phẩm', dataIndex: 'name' },
                        { title: 'Từ', render: (_, r) => (r.from ? place(r.from) : '—') },
                        { title: 'Đến', render: (_, r) => (r.to ? place(r.to) : '—') },
                        { title: 'Số lượng', dataIndex: 'qty', align: 'right' },
                        { title: 'Lý do', dataIndex: 'reason' },
                        { title: 'Người làm', dataIndex: 'username' },
                    ]} />
            )}
        </PageContainer>
    );
}
