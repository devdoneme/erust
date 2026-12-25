import { useEffect, useMemo, useState } from 'react';
import { ModalForm, ProFormText } from '@ant-design/pro-components';
import { App, Radio, Space, Tree } from 'antd';
import type { ReactElement, ReactNode } from 'react';
import { current, get, message as text } from './api';

export const ALL = 'Magento_Backend::all';

/** The server's rules are written in English. */
const SAID: [string, string][] = [
    ['The password entered for the current user is invalid', 'Mật khẩu của bạn không đúng, hoặc tài khoản đang bị tạm khóa vì sai nhiều lần.'],
    ['The password must be 8', 'Mật khẩu phải từ 8 ký tự, có cả chữ và số.'],
    ['Sorry, but this password has already been used', 'Mật khẩu này đã dùng trước đây. Hãy chọn mật khẩu khác.'],
    ['You cannot give or change more access', 'Bạn không thể cấp hoặc sửa quyền cao hơn quyền của mình.'],
    ['At least one active account with all', 'Phải còn ít nhất một tài khoản toàn quyền đang hoạt động.'],
    ['You cannot deactivate your own', 'Bạn không thể tự khóa tài khoản của mình.'],
    ['You cannot delete your own', 'Bạn không thể tự xóa tài khoản của mình.'],
    ['This role is still in use', 'Vai trò này còn người dùng. Hãy chuyển họ sang vai trò khác trước.'],
    ['A role with this name', 'Đã có vai trò trùng tên.'],
    ['A user with the same', 'Tên đăng nhập hoặc email đã có người dùng.'],
    ['An integration with this name', 'Đã có tích hợp trùng tên.'],
    ['Choose at least one resource', 'Hãy chọn ít nhất một quyền.'],
    ['Please enter a valid email', 'Email không hợp lệ.'],
    ['The code is not right', 'Mã chưa đúng hoặc đã dùng. Hãy nhập mã mới nhất trên điện thoại.'],
    ['This shop requires two-factor', 'Cửa hàng bắt buộc xác thực 2 lớp nên không tắt được.'],
    ['Two-factor authentication is on already', 'Xác thực 2 lớp đã bật.'],
    ['Start setting up two-factor', 'Hãy bắt đầu cài lại xác thực 2 lớp.'],
    ['The callback and identity link', 'Địa chỉ phải bắt đầu bằng https://'],
    ['Enter both the callback', 'Hãy nhập cả hai địa chỉ, hoặc bỏ trống cả hai.'],
    ['The attempt to post data', 'Không gửi được khóa tới hệ thống kia. Kiểm tra lại địa chỉ callback.'],
];
export const explained = (error: unknown) => SAID.find(([start]) => text(error).startsWith(start))?.[1] ?? text(error);

export const OwnPassword = () => (
    <ProFormText.Password name="current_password" label={`Mật khẩu của bạn (${current().username})`} tooltip="Để chắc chắn chính bạn đang thay đổi"
        rules={[{ required: true, message: 'Nhập mật khẩu bạn đang dùng để đăng nhập' }]} fieldProps={{ autoComplete: 'current-password' }} />
);

/** Asks for one's password before something that matters. */
export function Confirm({ title, children, trigger, okText, danger, onConfirm }: {
    title: string; children?: ReactNode; trigger: ReactElement; okText: string; danger?: boolean; onConfirm: (password: string) => Promise<void>;
}) {
    const { message } = App.useApp();
    return (
        <ModalForm<{ current_password: string }> title={title} width={440} trigger={trigger} modalProps={{ destroyOnHidden: true }}
            submitter={{ searchConfig: { submitText: okText, resetText: 'Hủy' }, submitButtonProps: { danger } }}
            onFinish={async ({ current_password }) => {
                try {
                    await onConfirm(current_password);
                    return true;
                } catch (e) {
                    message.error(explained(e));
                    return false;
                }
            }}>
            {children && <div style={{ marginBottom: 16 }}>{children}</div>}
            <OwnPassword />
        </ModalForm>
    );
}

interface Group { title: string; children: { id: string; title: string }[] }

export function useResources() {
    const [groups, setGroups] = useState<Group[]>([]);
    useEffect(() => { get<Group[]>('v1/admin/acl').then(setGroups, () => undefined); }, []);
    const titles = useMemo(() => new Map(groups.flatMap((g) => g.children).map((r) => [r.id, r.title])), [groups]);
    return { groups, title: (id: string) => (id === ALL ? 'Toàn quyền' : titles.get(id) ?? id) };
}

/** A form field: every resource, or those ticked. */
export function Resources({ value = [], onChange, groups }: { value?: string[]; onChange?: (v: string[]) => void; groups: Group[] }) {
    const mine = current().resources;
    const full = mine.includes(ALL);
    const all = value.includes(ALL);
    return (
        <Space orientation="vertical" style={{ width: '100%' }}>
            <Radio.Group value={all} onChange={(e) => onChange?.(e.target.value ? [ALL] : [])}
                options={[{ value: true, label: 'Toàn quyền', disabled: !full }, { value: false, label: 'Chọn từng quyền' }]} />
            {!all && groups.length > 0 && (
                <div style={{ maxHeight: 320, overflow: 'auto', border: '1px solid rgba(128, 128, 128, 0.35)', borderRadius: 6, padding: 8 }}>
                    <Tree checkable selectable={false} defaultExpandAll checkedKeys={value}
                        treeData={groups.map((g) => ({
                            key: g.title, title: g.title,
                            // What one may not do oneself cannot be given.
                            children: g.children.map((r) => ({ key: r.id, title: r.title, disableCheckbox: !full && !mine.includes(r.id) })),
                        }))}
                        onCheck={(keys) => onChange?.((keys as React.Key[]).map(String).filter((k) => k.includes('::')))} />
                </div>
            )}
        </Space>
    );
}
