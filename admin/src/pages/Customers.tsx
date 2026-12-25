import { useEffect, useRef, useState } from 'react';
import { type ActionType, PageContainer, ProTable } from '@ant-design/pro-components';
import { App, Select } from 'antd';
import { useSearchParams } from 'react-router-dom';
import { ACL, get, may, message as text, money, put } from '../api';

interface Row { id: number; email: string; firstname: string; lastname: string; telephone?: string; group_id: number; orders: number; spent: number }
interface Group { id: number; code: string }

export default function Customers() {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const [groups, setGroups] = useState<Group[]>([]);
    const [params] = useSearchParams();
    const load = () => get<{ items: Group[] }>('rest/customerGroups/search').then((g) => setGroups(g.items), (e) => message.error(text(e)));
    useEffect(() => { if (may(ACL.groups)) void load(); }, []);
    // 0 is for visitors who are not signed in.
    const options = groups.filter((g) => g.id > 0).map((g) => ({ value: g.id, label: g.code }));
    return (
        <PageContainer title="Khách hàng">
            <ProTable<Row> actionRef={table} rowKey="id" scroll={{ x: 'max-content' }}
                form={{ initialValues: { group_id: Number(params.get('group')) || undefined } }}
                request={async ({ current, pageSize, q, group_id }) => {
                    const found = await get<{ items: Row[]; total: number }>('v1/admin/customers', { page: current, size: pageSize, q, group_id });
                    return { data: found.items, total: found.total, success: true };
                }}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Tên, email hoặc điện thoại' } },
                    { title: 'Khách', search: false, render: (_, r) => `${r.firstname} ${r.lastname}` },
                    { title: 'Email', dataIndex: 'email', search: false },
                    { title: 'Điện thoại', dataIndex: 'telephone', search: false },
                    {
                        title: 'Nhóm', dataIndex: 'group_id', valueType: 'select', fieldProps: { options }, search: may(ACL.groups) ? undefined : false,
                        render: (_, r) => (options.length === 0 ? r.group_id : (
                            <Select value={r.group_id} options={options} style={{ minWidth: 140 }} aria-label="Nhóm khách" onChange={async (group_id) => {
                                try {
                                    await put(`rest/customers/${r.id}/group`, { group_id });
                                    message.success('Đã đổi nhóm');
                                } catch (e) {
                                    message.error(text(e));
                                }
                                table.current?.reload();
                            }} />
                        )),
                    },
                    { title: 'Số đơn', dataIndex: 'orders', search: false, align: 'right' },
                    { title: 'Tổng mua', search: false, align: 'right', render: (_, r) => money(r.spent) },
                ]} />
        </PageContainer>
    );
}
