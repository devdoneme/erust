import { useEffect, useState } from 'react';
import { PageContainer, ProCard, ProForm, ProFormText } from '@ant-design/pro-components';
import { Alert, App, Spin } from 'antd';
import { useSearchParams } from 'react-router-dom';
import { get, message as text, put } from '../api';
import { explained, OwnPassword } from '../access';
import LayoutSettings from './LayoutSettings';
import TwoFactor from './TwoFactor';

interface Me { username: string; firstname: string; lastname: string; email?: string; role: string; two_factor: boolean; two_factor_forced: boolean }

export default function Account() {
    const { message } = App.useApp();
    const [form] = ProForm.useForm();
    const [params, setParams] = useSearchParams();
    const asked = params.get('tab') ?? '';
    const tab = ['layout', 'two-factor'].includes(asked) ? asked : 'profile';
    const [me, setMe] = useState<Me>();
    const [error, setError] = useState('');
    useEffect(() => { get<Me>('v1/admin/account').then(setMe, (e) => setError(text(e))); }, []);
    if (error) return <PageContainer title="Tài khoản của tôi"><Alert type="error" title={error} /></PageContainer>;
    if (!me) return <Spin style={{ display: 'block', margin: '80px auto' }} />;
    return (
        <PageContainer title="Tài khoản của tôi" subTitle={`${me.username} · ${me.role}`} tabActiveKey={tab} onTabChange={(key) => setParams(key === 'profile' ? {} : { tab: key })}
            tabList={[{ key: 'profile', tab: 'Thông tin và mật khẩu' }, { key: 'two-factor', tab: 'Xác thực 2 lớp' }, { key: 'layout', tab: 'Thiết lập giao diện' }]}>
            {tab === 'two-factor' ? <TwoFactor on={me.two_factor} forced={me.two_factor_forced} changed={(two_factor) => setMe({ ...me, two_factor })} /> : tab === 'layout' ? <LayoutSettings /> : <ProCard style={{ maxWidth: 560 }}>
                <ProForm form={form} initialValues={me} submitter={{ searchConfig: { submitText: 'Lưu' }, resetButtonProps: false }} onFinish={async (values) => {
                    try {
                        await put('v1/admin/account', values);
                        form.setFieldsValue({ password: undefined, current_password: undefined });
                        message.success(values.password ? 'Đã đổi mật khẩu. Các nơi khác đã bị đăng xuất.' : 'Đã lưu');
                    } catch (e) {
                        message.error(explained(e));
                    }
                }}>
                    <ProFormText name="lastname" label="Họ" rules={[{ required: true, max: 32 }]} />
                    <ProFormText name="firstname" label="Tên" rules={[{ required: true, max: 32 }]} />
                    <ProFormText name="email" label="Email" rules={[{ required: true, type: 'email' }]} />
                    <ProFormText.Password name="password" label="Mật khẩu mới" extra="Bỏ trống để giữ mật khẩu cũ. Từ 8 ký tự, có cả chữ và số" rules={[{ min: 8 }]} fieldProps={{ autoComplete: 'new-password' }} />
                    <OwnPassword />
                </ProForm>
            </ProCard>}
        </PageContainer>
    );
}
