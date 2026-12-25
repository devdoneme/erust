import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProForm, ProFormText, ProTable } from '@ant-design/pro-components';
import { Alert, App, Button, Descriptions, Modal, Space, Tag, Typography } from 'antd';
import { del, get, message as text, post, put, time } from '../api';
import { Confirm, explained, OwnPassword, Resources, useResources } from '../access';

interface Integration {
    id: number; name: string; email: string; endpoint: string; identity_link_url: string; resources: string[];
    status: 'active' | 'waiting' | 'inactive'; updated_at: number;
}
interface Keys { consumer_key: string; consumer_secret: string; access_token: string; access_token_secret: string }

const STATUS = {
    active: <Tag color="green">Đang hoạt động</Tag>,
    waiting: <Tag color="gold">Chờ hệ thống kia xác nhận</Tag>,
    inactive: <Tag>Chưa kích hoạt</Tag>,
};

export default function Integrations() {
    const { message } = App.useApp();
    const { groups, title } = useResources();
    const [items, setItems] = useState<Integration[]>();
    const [keys, setKeys] = useState<Keys>();
    const [link, setLink] = useState('');
    const [error, setError] = useState('');
    const reload = () => get<Integration[]>('v1/admin/integrations').then(setItems, (e) => setError(text(e)));
    useEffect(() => { void reload(); }, []);

    const activate = async (i: Integration, current_password: string) => {
        const answer = await post<Keys | { identity_link_url: string }>(`v1/admin/integrations/${i.id}/activate`, { current_password });
        if ('consumer_key' in answer) setKeys(answer);
        else setLink(answer.identity_link_url);
        await reload();
    };
    const form = (item?: Integration) => (
        <ModalForm key="form" title={item ? `Sửa ${item.name}` : 'Thêm tích hợp'} width={560} modalProps={{ destroyOnHidden: true }}
            trigger={item ? <a>Sửa</a> : <Button type="primary">Thêm tích hợp</Button>}
            initialValues={item ?? { resources: [] }}
            onFinish={async (v) => {
                try {
                    const body = {
                        name: v.name, email: v.email ?? '', endpoint: v.endpoint ?? '', identity_link_url: v.identity_link_url ?? '',
                        resources: v.resources, current_password: v.current_password,
                    };
                    if (item) await put(`v1/admin/integrations/${item.id}`, body);
                    else await post('v1/admin/integrations', body);
                    message.success(item ? 'Đã lưu tích hợp' : 'Đã thêm. Bấm Kích hoạt để tạo khóa.');
                    await reload();
                    return true;
                } catch (e) {
                    message.error(explained(e));
                    return false;
                }
            }}>
            <ProFormText name="name" label="Tên" placeholder="Phần mềm kế toán" rules={[{ required: true, max: 255 }]} />
            <ProFormText name="email" label="Email liên hệ" rules={[{ type: 'email' }]} />
            <ProForm.Item name="resources" label="Được phép làm" rules={[{ required: true, type: 'array', min: 1, message: 'Chọn ít nhất một quyền' }]}>
                <Resources groups={groups} />
            </ProForm.Item>
            <ProFormText name="endpoint" label="Địa chỉ callback" placeholder="https://…" tooltip="Chỉ cần khi hệ thống kia tự nhận khóa. Bỏ trống nếu bạn sẽ tự chép khóa sang" />
            <ProFormText name="identity_link_url" label="Địa chỉ trang đăng nhập của hệ thống kia" placeholder="https://…" />
            <OwnPassword />
        </ModalForm>
    );

    if (error) return <PageContainer title="Tích hợp"><Alert type="error" title={error} /></PageContainer>;
    return (
        <PageContainer title="Tích hợp" subTitle="Phần mềm khác gọi API của cửa hàng bằng khóa riêng (OAuth 1.0a, như Magento)">
            <ProTable<Integration> rowKey="id" loading={!items} search={false} options={false} pagination={false} scroll={{ x: 'max-content' }} dataSource={items} toolBarRender={() => [form()]}
                columns={[
                    { title: 'Tên', render: (_, i) => <>{i.name}{i.email && <div><Typography.Text type="secondary">{i.email}</Typography.Text></div>}</> },
                    {
                        title: 'Quyền', render: (_, i) => (
                            <Space wrap size={[0, 4]} style={{ maxWidth: 480 }}>
                                {i.resources.slice(0, 5).map((id) => <Tag key={id}>{title(id)}</Tag>)}
                                {i.resources.length > 5 && <span>và {i.resources.length - 5} quyền khác</span>}
                            </Space>
                        ),
                    },
                    { title: 'Trạng thái', render: (_, i) => STATUS[i.status] },
                    { title: 'Cập nhật', render: (_, i) => time(i.updated_at) },
                    {
                        title: '', render: (_, i) => (
                            <Space>
                                {i.status === 'active' && (
                                    <Confirm title={`Khóa của ${i.name}`} okText="Xem khóa" trigger={<a>Xem khóa</a>}
                                        onConfirm={async (current_password) => setKeys(await post<Keys>(`v1/admin/integrations/${i.id}/keys`, { current_password }))} />
                                )}
                                <Confirm title={i.status === 'inactive' ? `Kích hoạt ${i.name}?` : `Tạo khóa mới cho ${i.name}?`} okText={i.status === 'inactive' ? 'Kích hoạt' : 'Tạo khóa mới'}
                                    danger={i.status !== 'inactive'} trigger={<a>{i.status === 'inactive' ? 'Kích hoạt' : 'Đổi khóa'}</a>} onConfirm={(p) => activate(i, p)}>
                                    {i.status !== 'inactive' && 'Khóa cũ sẽ ngừng dùng được ngay. '}Hệ thống này sẽ được phép: {i.resources.map(title).join(', ')}.
                                </Confirm>
                                {form(i)}
                                {i.status !== 'inactive' && (
                                    <Confirm title={`Ngừng ${i.name}?`} okText="Ngừng" danger trigger={<a>Ngừng</a>} onConfirm={async (current_password) => {
                                        await post(`v1/admin/integrations/${i.id}/deactivate`, { current_password });
                                        message.success('Đã ngừng và xóa khóa');
                                        await reload();
                                    }}>Khóa bị xóa ngay. Kích hoạt lại sẽ tạo khóa mới.</Confirm>
                                )}
                                <Confirm title={`Xóa ${i.name}?`} okText="Xóa" danger trigger={<a>Xóa</a>} onConfirm={async (current_password) => {
                                    await del(`v1/admin/integrations/${i.id}`, { current_password });
                                    message.success('Đã xóa tích hợp');
                                    await reload();
                                }} />
                            </Space>
                        ),
                    },
                ]} />
            <Modal title="Khóa kết nối" open={!!keys} onCancel={() => setKeys(undefined)} footer={<Button type="primary" onClick={() => setKeys(undefined)}>Xong</Button>} destroyOnHidden>
                <Alert type="warning" showIcon title="Ai có bốn khóa này đều gọi được API với quyền đã cấp. Chỉ gửi cho hệ thống cần dùng." style={{ marginBottom: 16 }} />
                {keys && (
                    <Descriptions column={1} bordered size="small" layout="vertical" items={([
                        ['Consumer Key', keys.consumer_key], ['Consumer Secret', keys.consumer_secret], ['Access Token', keys.access_token], ['Access Token Secret', keys.access_token_secret],
                    ] as const).map(([label, value]) => ({ key: label, label, children: <Typography.Text code copyable>{value}</Typography.Text> }))} />
                )}
            </Modal>
            <Modal title="Đã gửi khóa" open={!!link} onCancel={() => setLink('')} footer={<Button onClick={() => { setLink(''); void reload(); }}>Đóng</Button>}>
                <p>Đăng nhập vào hệ thống kia để hoàn tất kết nối. Khi nó nhận xong token, trạng thái sẽ thành “Đang hoạt động”.</p>
                <a href={link} target="_blank" rel="noopener noreferrer">{link}</a>
            </Modal>
        </PageContainer>
    );
}
