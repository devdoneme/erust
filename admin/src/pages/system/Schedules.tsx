import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProForm, ProFormDateTimePicker, ProFormSelect, ProFormSwitch, ProFormText, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space, Tag, Typography } from 'antd';
import dayjs from 'dayjs';
import { ACL, del, get, may, message as text, post, put, time } from '../../api';
import { ENTITIES, inVietnamese } from '../../operations';
import { allowed } from './Exchange';

interface Schedule {
    id: number; name: string; direction: 'import' | 'export'; entity: string; file: string; every: 'day' | 'week' | 'month';
    next_run_at: number; last_run_at?: number; is_active: boolean; has_file: boolean;
}
const EVERY = { day: 'Hằng ngày', week: 'Hằng tuần', month: 'Hằng tháng' };
const WAYS = { import: 'Nhập', export: 'Xuất' };

export default function Schedules() {
    const { message } = App.useApp();
    const [items, setItems] = useState<Schedule[]>();
    const [running, setRunning] = useState<number>();
    const reload = () => get<Schedule[]>('v1/admin/system/schedules').then(setItems, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const run = async (s: Schedule) => {
        setRunning(s.id);
        try {
            if (await post<boolean>(`v1/admin/system/schedules/${s.id}/run`)) message.success(s.direction === 'export' ? 'Đã xuất file' : 'Đã nhập file');
            else message.error('Bị lỗi. Xem chi tiết ở Tác vụ hàng loạt.');
        } catch (e) {
            message.error(inVietnamese(text(e)));
        }
        setRunning(undefined);
        await reload();
    };
    const form = (item?: Schedule) => (
        <ModalForm key="form" title={item ? `Sửa ${item.name}` : 'Thêm lịch'} width={560} modalProps={{ destroyOnHidden: true }} trigger={item ? <a>Sửa</a> : <Button type="primary">Thêm lịch</Button>}
            initialValues={item ? { ...item, next_run_at: dayjs.unix(item.next_run_at) } : { direction: 'export', entity: 'products', every: 'day', is_active: true, next_run_at: dayjs().add(1, 'day').startOf('day').add(1, 'hour') }}
            onFinish={async (v) => {
                try {
                    const body = { ...v, next_run_at: dayjs(v.next_run_at as string).unix() };
                    await (item ? put(`v1/admin/system/schedules/${item.id}`, body) : post('v1/admin/system/schedules', body));
                    await reload();
                    return true;
                } catch (e) {
                    message.error(inVietnamese(text(e)));
                    return false;
                }
            }}>
            <ProFormText name="name" label="Tên" rules={[{ required: true, max: 100 }]} />
            <ProForm.Group>
                <ProFormSelect name="direction" label="Việc" width="sm" allowClear={false} options={Object.entries(WAYS).filter(([w]) => may(w === 'import' ? ACL.import : ACL.export)).map(([value, label]) => ({ value, label }))} rules={[{ required: true }]} />
                <ProFormSelect name="entity" label="Dữ liệu" width="sm" allowClear={false} options={allowed.map((value) => ({ value, label: ENTITIES[value] }))} rules={[{ required: true }]} />
            </ProForm.Group>
            <ProFormText name="file" label="Tên file" placeholder="ton-kho.csv" extra="Nằm trong thư mục storage/exchange của máy chủ. File đã nhập xong được đổi tên để không nhập lại."
                rules={[{ required: true }, { pattern: /^[A-Za-z0-9_-]{1,96}\.csv$/, message: 'Chữ không dấu, số, - hoặc _ và kết thúc bằng .csv' }]} />
            <ProForm.Group>
                <ProFormSelect name="every" label="Lặp lại" width="sm" allowClear={false} options={Object.entries(EVERY).map(([value, label]) => ({ value, label }))} rules={[{ required: true }]} />
                <ProFormDateTimePicker name="next_run_at" label="Lần chạy tới" width="sm" fieldProps={{ format: 'DD/MM/YYYY HH:mm' }} rules={[{ required: true }]} />
                <ProFormSwitch name="is_active" label="Bật" />
            </ProForm.Group>
        </ModalForm>
    );
    return (
        <PageContainer title="Nhập và xuất theo lịch">
            <ProTable<Schedule> rowKey="id" search={false} options={false} pagination={false} scroll={{ x: 'max-content' }} loading={!items} dataSource={items} toolBarRender={() => [form()]}
                columns={[
                    { title: 'Tên', dataIndex: 'name' },
                    { title: 'Việc', render: (_, s) => `${WAYS[s.direction]}: ${ENTITIES[s.entity]}` },
                    { title: 'File', render: (_, s) => <Typography.Text code>{s.file}</Typography.Text> },
                    { title: 'Lặp lại', render: (_, s) => (s.is_active ? EVERY[s.every] : <Tag>Đã tắt</Tag>) },
                    { title: 'Lần tới', render: (_, s) => (s.is_active ? time(s.next_run_at) : '—') },
                    { title: 'Lần cuối', render: (_, s) => time(s.last_run_at) },
                    {
                        title: '', render: (_, s) => (
                            <Space>
                                <Button type="link" size="small" style={{ padding: 0 }} loading={running === s.id} onClick={() => run(s)}>Chạy ngay</Button>
                                {s.direction === 'export' && s.has_file && <a href={`/admin/api/v1/admin/system/schedules/${s.id}/export`}>Tải file</a>}
                                {form(s)}
                                <Popconfirm title={`Xóa lịch ${s.name}?`} onConfirm={() => del(`v1/admin/system/schedules/${s.id}`).then(reload, (e) => message.error(text(e)))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
