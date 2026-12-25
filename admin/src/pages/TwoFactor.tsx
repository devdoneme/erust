import { useState } from 'react';
import { ProCard, ProForm, ProFormText } from '@ant-design/pro-components';
import { Alert, App, Button, Space, Typography } from 'antd';
import { del, post, put } from '../api';
import { Confirm, explained, OwnPassword } from '../access';

const Code = () => (
    <ProFormText name="code" label="Mã 6 số trên điện thoại" rules={[{ required: true, message: 'Nhập mã trên ứng dụng' }]}
        fieldProps={{ autoComplete: 'one-time-code', inputMode: 'numeric', maxLength: 7 }} />
);

/** One's own second step of signing in. */
export default function TwoFactor({ on, forced, changed }: { on: boolean; forced: boolean; changed: (on: boolean) => void }) {
    const { message } = App.useApp();
    const [setup, setSetup] = useState<{ secret: string; picture: string }>();
    // Resolves to whether it worked, so that the form stays open otherwise.
    const attempt = async (what: () => Promise<unknown>, done: string, next: boolean) => {
        try {
            await what();
            message.success(done);
            setSetup(undefined);
            changed(next);
        } catch (e) {
            message.error(explained(e));
        }
    };
    if (on) return (
        <ProCard style={{ maxWidth: 560 }}>
            <Alert type="success" showIcon title="Xác thực 2 lớp đang bật" description="Mỗi lần đăng nhập cần mật khẩu và mã trên điện thoại." style={{ marginBottom: 24 }} />
            {forced ? <Typography.Text type="secondary">Cửa hàng bắt buộc xác thực 2 lớp nên không tắt được.</Typography.Text> : (
                <ProForm key="off" submitter={{ searchConfig: { submitText: 'Tắt xác thực 2 lớp' }, submitButtonProps: { danger: true }, resetButtonProps: false }}
                    onFinish={(values) => attempt(() => del('v1/admin/account/two-factor', values), 'Đã tắt xác thực 2 lớp', false)}>
                    <Code />
                    <OwnPassword />
                </ProForm>
            )}
        </ProCard>
    );
    if (setup) return (
        <ProCard style={{ maxWidth: 560 }}>
            <Typography.Paragraph>Quét hình bằng ứng dụng như Google Authenticator, rồi nhập mã 6 số ứng dụng hiện ra.</Typography.Paragraph>
            <img src={setup.picture} width={200} height={200} alt="Mã QR cho ứng dụng xác thực" />
            <Typography.Paragraph style={{ marginTop: 12 }}>Không quét được? Nhập khóa này: <Typography.Text code copyable>{setup.secret}</Typography.Text></Typography.Paragraph>
            <ProForm key="on" submitter={{ searchConfig: { submitText: 'Bật' }, resetButtonProps: false }}
                onFinish={(values) => attempt(() => put('v1/admin/account/two-factor', values), 'Đã bật xác thực 2 lớp. Các nơi khác đã bị đăng xuất.', true)}>
                <Code />
            </ProForm>
        </ProCard>
    );
    return (
        <ProCard style={{ maxWidth: 560 }}>
            <Space orientation="vertical" size="middle">
                <Typography.Text>Khi bật, đăng nhập cần thêm mã trên điện thoại của bạn. Người biết mật khẩu cũng không vào được.</Typography.Text>
                <Confirm title="Bật xác thực 2 lớp" okText="Tiếp tục" trigger={<Button type="primary">Bật xác thực 2 lớp</Button>}
                    onConfirm={async (current_password) => setSetup(await post('v1/admin/account/two-factor', { current_password }))} />
            </Space>
        </ProCard>
    );
}
