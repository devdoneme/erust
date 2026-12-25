import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormSelect, ProFormSwitch, ProFormText, ProFormTextArea, ProTable } from '@ant-design/pro-components';
import { Alert, App, Button, Popconfirm, Space, Tag } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, del, get, may, message as text, post, put } from '../api';
import { StoreField, storeName, type StoreView } from '../storeviews';

interface Agreement { id: number; store_id: number; name: string; content: string; checkbox_text: string; mode: 'manual' | 'auto'; is_active: boolean }
interface All { items: Agreement[]; asked: boolean; stores: StoreView[] }

const MODES = { manual: 'Khách phải đánh dấu đồng ý', auto: 'Tự động đồng ý khi đặt hàng' };

export default function Agreements() {
    const { message } = App.useApp();
    const [all, setAll] = useState<All>();
    const reload = () => get<All>('v1/admin/agreements').then(setAll, (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const run = async (act: Promise<unknown>) => {
        try {
            await act;
            await reload();
            return true;
        } catch (e) {
            message.error(text(e));
            return false;
        }
    };
    const stores = all?.stores ?? [];
    const form = (a?: Agreement) => (
        <ModalForm<Omit<Agreement, 'id'>> key="form" title={a ? 'Sửa điều khoản' : 'Thêm điều khoản'} width={680} modalProps={{ destroyOnHidden: true, mask: { closable: false } }}
            initialValues={a ?? { store_id: 0, mode: 'manual', is_active: true }} trigger={a ? <a>Sửa</a> : <Button type="primary">Thêm điều khoản</Button>}
            onFinish={(v) => {
                const body = { store_id: v.store_id, name: v.name, content: v.content, checkbox_text: v.checkbox_text, mode: v.mode, is_active: v.is_active };
                return run(a ? put(`v1/admin/agreements/${a.id}`, body) : post('v1/admin/agreements', body));
            }}>
            <ProFormText name="name" label="Tên" rules={[{ required: true, whitespace: true }]} />
            <ProFormTextArea name="content" label="Nội dung" fieldProps={{ autoSize: { minRows: 8, maxRows: 20 } }} rules={[{ required: true, whitespace: true }]} />
            <ProFormText name="checkbox_text" label="Câu đồng ý" placeholder="Tôi đồng ý với điều khoản mua hàng" extra="Gửi kèm qua API; trang đặt hàng dùng câu chung của giao diện." rules={[{ required: true, whitespace: true }]} />
            <ProFormSelect name="mode" label="Cách đồng ý" allowClear={false} valueEnum={MODES} />
            <StoreField stores={stores} />
            <ProFormSwitch name="is_active" label="Đang dùng" />
        </ModalForm>
    );
    return (
        <PageContainer title="Điều khoản mua hàng">
            {all && !all.asked && (
                <Alert type="warning" showIcon style={{ marginBottom: 16 }} title="Khách chưa được hỏi các điều khoản này."
                    description={<>Bật <strong>Bắt đồng ý điều khoản</strong> trong {may(ACL.config) ? <Link to="/stores/settings">Cấu hình</Link> : 'Cấu hình'} để hiện chúng ở bước đặt hàng.</>} />
            )}
            <ProTable<Agreement> rowKey="id" search={false} options={false} pagination={false} loading={!all} dataSource={all?.items} scroll={{ x: 'max-content' }} toolBarRender={() => [form()]}
                columns={[
                    { title: 'Tên', dataIndex: 'name' },
                    { title: 'Cách đồng ý', render: (_, a) => MODES[a.mode] },
                    { title: 'Cửa hàng', hidden: stores.length < 2, render: (_, a) => storeName(stores, a.store_id) },
                    { title: 'Trạng thái', render: (_, a) => (a.is_active ? <Tag color="green">Đang dùng</Tag> : <Tag>Đang tắt</Tag>) },
                    { title: '', render: (_, a) => <Space>{form(a)}<Popconfirm title={`Xóa ${a.name}?`} onConfirm={() => run(del(`v1/admin/agreements/${a.id}`))}><a>Xóa</a></Popconfirm></Space> },
                ]} />
        </PageContainer>
    );
}
