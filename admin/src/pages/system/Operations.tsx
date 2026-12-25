import { PageContainer, ProTable } from '@ant-design/pro-components';
import { Popover } from 'antd';
import { get, PRODUCT_STATUS, time } from '../../api';
import { ENTITIES, inVietnamese, named, State, type Operation } from '../../operations';

/** The import history, or everything done in the background. */
export default function Operations({ imports = false }: { imports?: boolean }) {
    return (
        <PageContainer title={imports ? 'Lịch sử nhập' : 'Tác vụ hàng loạt'}>
            <ProTable<Operation> rowKey="id" search={false} scroll={{ x: 'max-content' }} polling={(rows) => (rows.some((r) => r.status === 'running') ? 3000 : 0)}
                request={async ({ current, pageSize }) => {
                    const found = await get<{ items: Operation[]; total: number }>('v1/admin/system/operations', { page: current, size: pageSize, kind: imports ? 'import' : '' });
                    return { data: found.items, total: found.total, success: true };
                }}
                columns={[
                    { title: 'Lúc', render: (_, o) => time(o.started_at) },
                    { title: 'Người làm', dataIndex: 'username' },
                    { title: imports ? 'Dữ liệu' : 'Tác vụ', render: (_, o) => (imports ? ENTITIES[o.entity] : `${named(o)}${o.check_only ? ' (chỉ kiểm tra)' : ''}`) },
                    { title: imports ? 'File' : 'Chi tiết', render: (_, o) => (o.kind === 'products' ? PRODUCT_STATUS[o.label]?.text : o.label) || '—' },
                    { title: 'Kết quả', render: (_, o) => <State of={o.status} /> },
                    { title: 'Thêm mới', dataIndex: 'created', align: 'right' },
                    { title: 'Cập nhật', dataIndex: 'updated', align: 'right' },
                    { title: 'Thời gian', align: 'right', render: (_, o) => (o.finished_at ? `${Math.max(o.finished_at - o.started_at, 0)} giây` : '—') },
                    {
                        title: 'Lỗi', render: (_, o) => (o.errors.length === 0 ? '—' : (
                            <Popover trigger="click" content={<div style={{ maxWidth: 420, maxHeight: 300, overflow: 'auto' }}>{o.errors.map((e, i) => <div key={i}>{inVietnamese(e)}</div>)}</div>}><a>{o.errors.length} lỗi</a></Popover>
                        )),
                    },
                ]} />
        </PageContainer>
    );
}
