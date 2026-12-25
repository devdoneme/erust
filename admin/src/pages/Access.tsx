import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormSelect, ProFormSwitch, ProFormText, ProForm, ProTable } from '@ant-design/pro-components';
import { Alert, App, Button, Space, Spin, Tag } from 'antd';
import { ACL, del, get, may, message as text, post, put, time } from '../api';
import { Confirm, explained, OwnPassword, Resources, useResources } from '../access';

interface User {
    id: number; username: string; firstname: string; lastname: string; email?: string; is_active: boolean; role_id: number; role: string;
    locked_until?: number; last_login_at?: number; sessions: number; is_self: boolean; two_factor: boolean;
}
interface Role { id: number; name: string; resources: string[]; users: number }

function Users({ users, roles, reload, locked }: { locked: boolean; users: User[]; roles: Role[]; reload: () => Promise<void> }) {
    const { message } = App.useApp();
    const act = async (path: string, done: string) => {
        try {
            await post(path);
            message.success(done);
            await reload();
        } catch (e) {
            message.error(explained(e));
        }
    };
    const form = (user?: User) => (
        <ModalForm key="form" title={user ? `Sửa ${user.username}` : 'Thêm tài khoản'} width={560} modalProps={{ destroyOnHidden: true }}
            trigger={user ? <a>Sửa</a> : <Button type="primary">Thêm tài khoản</Button>}
            initialValues={user ?? { is_active: true }}
            onFinish={async (values) => {
                try {
                    if (user) await put(`v1/admin/users/${user.id}`, values);
                    else await post('v1/admin/users', values);
                    message.success('Đã lưu tài khoản');
                    await reload();
                    return true;
                } catch (e) {
                    message.error(explained(e));
                    return false;
                }
            }}>
            <ProForm.Group>
                <ProFormText name="lastname" label="Họ" width="sm" rules={[{ required: true, max: 32 }]} />
                <ProFormText name="firstname" label="Tên" width="sm" rules={[{ required: true, max: 32 }]} />
            </ProForm.Group>
            <ProForm.Group>
                <ProFormText name="username" label="Tên đăng nhập" width="sm" rules={[{ required: true, max: 40 }]} fieldProps={{ autoComplete: 'off' }} />
                <ProFormText name="email" label="Email" width="sm" rules={[{ required: true, type: 'email' }]} />
            </ProForm.Group>
            <ProForm.Group>
                <ProFormSelect name="role_id" label="Vai trò" width="sm" rules={[{ required: true }]} options={roles.map((r) => ({ value: r.id, label: r.name }))} />
                <ProFormSwitch name="is_active" label="Hoạt động" disabled={user?.is_self} />
            </ProForm.Group>
            <ProFormText.Password name="password" label={user ? 'Mật khẩu mới' : 'Mật khẩu'} extra={user ? 'Bỏ trống để giữ mật khẩu cũ' : 'Từ 8 ký tự, có cả chữ và số'}
                rules={[{ required: !user }, { min: 8 }]} fieldProps={{ autoComplete: 'new-password' }} />
            <OwnPassword />
        </ModalForm>
    );
    return (
        <ProTable<User> rowKey="id" search={false} options={false} pagination={false} scroll={{ x: 'max-content' }} dataSource={users} toolBarRender={() => (locked ? [] : [form()])}
            locale={{ emptyText: locked ? 'Không có tài khoản nào đang bị khóa' : undefined }}
            columns={[
                { title: 'Tên đăng nhập', render: (_, u) => <Space>{u.username}{u.is_self && <Tag>Bạn</Tag>}</Space> },
                { title: 'Họ tên', render: (_, u) => `${u.lastname} ${u.firstname}`.trim() || '—' },
                { title: 'Email', render: (_, u) => u.email ?? '—' },
                { title: 'Vai trò', dataIndex: 'role' },
                { title: 'Trạng thái', render: (_, u) => (u.locked_until ? <Tag color="red">Tạm khóa đến {time(u.locked_until)}</Tag> : u.is_active ? <Tag color="green">Hoạt động</Tag> : <Tag>Đã tắt</Tag>) },
                { title: 'Xác thực 2 lớp', render: (_, u) => (u.two_factor ? <Tag color="green">Đã bật</Tag> : <Tag>Chưa</Tag>) },
                { title: 'Đăng nhập gần nhất', render: (_, u) => time(u.last_login_at) },
                {
                    title: '', render: (_, u) => (
                        <Space>
                            {form(u)}
                            {u.locked_until && <a onClick={() => act(`v1/admin/users/${u.id}/unlock`, 'Đã mở khóa')}>Mở khóa</a>}
                            {u.sessions > 0 && !u.is_self && <a onClick={() => act(`v1/admin/users/${u.id}/sign-out`, 'Đã đăng xuất tài khoản này ở mọi nơi')}>Đăng xuất</a>}
                            {u.two_factor && !u.is_self && (
                                <Confirm title={`Tắt xác thực 2 lớp của ${u.username}?`} okText="Tắt" danger trigger={<a>Tắt 2 lớp</a>} onConfirm={async (current_password) => {
                                    await post(`v1/admin/users/${u.id}/reset-two-factor`, { current_password });
                                    message.success('Đã tắt xác thực 2 lớp');
                                    await reload();
                                }}>Dùng khi người này mất điện thoại. Sau đó họ đăng nhập chỉ bằng mật khẩu, cho đến khi bật lại.</Confirm>
                            )}
                            {!u.is_self && (
                                <Confirm title={`Xóa tài khoản ${u.username}?`} okText="Xóa" danger trigger={<a>Xóa</a>} onConfirm={async (current_password) => {
                                    await del(`v1/admin/users/${u.id}`, { current_password });
                                    message.success('Đã xóa tài khoản');
                                    await reload();
                                }}>Tài khoản sẽ mất hẳn. Nếu chỉ muốn tạm ngưng, hãy sửa và tắt “Hoạt động”.</Confirm>
                            )}
                        </Space>
                    ),
                },
            ]} />
    );
}

function Roles({ roles, reload }: { roles: Role[]; reload: () => Promise<void> }) {
    const { message } = App.useApp();
    const { groups, title } = useResources();
    const form = (role?: Role) => (
        <ModalForm key="form" title={role ? `Sửa ${role.name}` : 'Thêm vai trò'} width={560} modalProps={{ destroyOnHidden: true }}
            trigger={role ? <a>Sửa</a> : <Button type="primary">Thêm vai trò</Button>}
            initialValues={role ?? { resources: [] }}
            onFinish={async ({ name, resources, current_password }) => {
                try {
                    const body = { name, resources, current_password };
                    if (role) await put(`v1/admin/roles/${role.id}`, body);
                    else await post('v1/admin/roles', body);
                    message.success('Đã lưu vai trò');
                    await reload();
                    return true;
                } catch (e) {
                    message.error(explained(e));
                    return false;
                }
            }}>
            <ProFormText name="name" label="Tên vai trò" rules={[{ required: true, max: 50 }]} />
            <ProForm.Item name="resources" label="Quyền" rules={[{ required: true, type: 'array', min: 1, message: 'Chọn ít nhất một quyền' }]}>
                <Resources groups={groups} />
            </ProForm.Item>
            <OwnPassword />
        </ModalForm>
    );
    return (
        <ProTable<Role> rowKey="id" search={false} options={false} pagination={false} scroll={{ x: 'max-content' }} dataSource={roles} toolBarRender={() => [form()]}
            columns={[
                { title: 'Vai trò', dataIndex: 'name' },
                {
                    title: 'Quyền', render: (_, r) => (
                        <Space wrap size={[0, 4]} style={{ maxWidth: 560 }}>
                            {r.resources.slice(0, 6).map((id) => <Tag key={id}>{title(id)}</Tag>)}
                            {r.resources.length > 6 && <span>và {r.resources.length - 6} quyền khác</span>}
                        </Space>
                    ),
                },
                { title: 'Số tài khoản', dataIndex: 'users', align: 'right' },
                {
                    title: '', render: (_, r) => (
                        <Space>
                            {form(r)}
                            {r.users === 0 && (
                                <Confirm title={`Xóa vai trò ${r.name}?`} okText="Xóa" danger trigger={<a>Xóa</a>} onConfirm={async (current_password) => {
                                    await del(`v1/admin/roles/${r.id}`, { current_password });
                                    message.success('Đã xóa vai trò');
                                    await reload();
                                }} />
                            )}
                        </Space>
                    ),
                },
            ]} />
    );
}

const TITLES = { users: 'Tất cả tài khoản', locked: 'Tài khoản bị khóa', roles: 'Vai trò' };

export default function Access({ show }: { show: keyof typeof TITLES }) {
    const [users, setUsers] = useState<User[]>([]);
    const [roles, setRoles] = useState<Role[]>();
    const [error, setError] = useState('');
    const reload = async () => {
        try {
            const [r, u] = await Promise.all([get<Role[]>('v1/admin/roles'), may(ACL.users) ? get<User[]>('v1/admin/users') : []]);
            setRoles(r);
            setUsers(u);
        } catch (e) {
            setError(text(e));
        }
    };
    useEffect(() => { void reload(); }, []);
    if (error) return <PageContainer title={TITLES[show]}><Alert type="error" title={error} /></PageContainer>;
    if (!roles) return <Spin style={{ display: 'block', margin: '80px auto' }} />;
    return (
        <PageContainer title={TITLES[show]}>
            {show === 'roles' ? <Roles roles={roles} reload={reload} />
                : <Users locked={show === 'locked'} users={show === 'locked' ? users.filter((u) => u.locked_until) : users} roles={roles} reload={reload} />}
        </PageContainer>
    );
}
