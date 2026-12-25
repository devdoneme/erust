import { PageContainer, ProTable } from '@ant-design/pro-components';
import { Tag, Typography } from 'antd';
import { get, time } from '../../api';

interface Entry { id: number; created_at: number; username: string; method: string; path: string; resource: string; what?: string; status: number; succeeded: boolean; ip: string }
const DID: Record<string, string> = { POST: 'Thêm / chạy', PUT: 'Sửa', DELETE: 'Xóa', GET: 'Xuất file' };
// People know the address without where it is mounted.
const short = (path: string) => path.replace(/^\/(admin\/api\/(rest|v1)|api\/v1|rest\/V1)/, '');

export function ActionLog() {
    return (
        <PageContainer title="Nhật ký thao tác" subTitle="Mọi thay đổi, lần đăng nhập và lần xuất dữ liệu trong 60 ngày qua">
            <ProTable<Entry> rowKey="id" scroll={{ x: 'max-content' }}
                request={async ({ current, pageSize, q, status }) => {
                    const found = await get<{ items: Entry[]; total: number }>('v1/admin/system/log', { page: current, size: pageSize, q, status });
                    return { data: found.items, total: found.total, success: true };
                }}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: 'Tên đăng nhập, địa chỉ hoặc IP' } },
                    { title: 'Lúc', search: false, render: (_, e) => time(e.created_at) },
                    { title: 'Người làm', search: false, dataIndex: 'username' },
                    { title: 'Việc', search: false, render: (_, e) => (e.resource === 'sign-in' ? 'Đăng nhập' : e.resource === 'password-reset' ? 'Đặt lại mật khẩu' : DID[e.method] ?? e.method) },
                    { title: 'Phần', search: false, render: (_, e) => (['sign-in', 'password-reset'].includes(e.resource) ? '—' : e.what ?? (e.resource || '—')) },
                    { title: 'Địa chỉ', search: false, render: (_, e) => <Typography.Text code>{short(e.path)}</Typography.Text> },
                    { title: 'Kết quả', dataIndex: 'status', valueEnum: { ok: 'Thành công', failed: 'Không được' }, render: (_, e) => (e.succeeded ? <Tag color="green">Thành công</Tag> : <Tag color="red">{e.status === 403 ? 'Không có quyền' : 'Không được'}</Tag>) },
                    { title: 'IP', search: false, render: (_, e) => e.ip || '—' },
                ]} />
        </PageContainer>
    );
}

export function Archives() {
    return (
        <PageContainer title="Nhật ký lưu trữ" subTitle="Nhật ký cũ hơn 60 ngày, gom theo tháng">
            <ProTable<{ month: string; entries: number; bytes: number }> rowKey="month" search={false} pagination={false} locale={{ emptyText: 'Chưa có nhật ký nào cũ hơn 60 ngày' }}
                request={async () => ({ data: await get('v1/admin/system/log/archives'), success: true })}
                columns={[
                    { title: 'Tháng', render: (_, a) => a.month.split('-').reverse().join('/') },
                    { title: 'Số dòng', align: 'right', render: (_, a) => a.entries.toLocaleString('vi-VN') },
                    { title: 'Dung lượng', align: 'right', render: (_, a) => `${Math.ceil(a.bytes / 1024)} KB` },
                    { title: '', render: (_, a) => <a href={`/admin/api/v1/admin/system/log/archives/${a.month}/export`}>Tải CSV</a> },
                ]} />
        </PageContainer>
    );
}
