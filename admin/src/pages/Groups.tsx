import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormText, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, del, get, may, message as text, post, put } from '../api';
import { inVietnamese } from '../operations';

interface Group { id: number; code: string; customers: number }

export default function Groups() {
    const { message } = App.useApp();
    const [groups, setGroups] = useState<Group[]>();
    const reload = () => get<{ items: Group[] }>('rest/customerGroups/search').then((g) => setGroups(g.items), (e) => message.error(text(e)));
    useEffect(() => { void reload(); }, []);
    const run = async (act: Promise<unknown>) => {
        try {
            await act;
            await reload();
            return true;
        } catch (e) {
            message.error({ content: inVietnamese(text(e)), duration: 6 });
            return false;
        }
    };
    const form = (g?: Group) => (
        <ModalForm<{ code: string }> key="form" title={g ? 'Đổi tên nhóm' : 'Thêm nhóm khách'} width={400} modalProps={{ destroyOnHidden: true }} initialValues={g}
            trigger={g ? <a>Đổi tên</a> : <Button type="primary">Thêm nhóm khách</Button>}
            onFinish={({ code }) => run(g ? put(`rest/customerGroups/${g.id}`, { group: { code } }) : post('rest/customerGroups', { group: { code } }))}>
            <ProFormText name="code" label="Tên nhóm" extra="File CSV khách hàng ghi nhóm bằng tên này." rules={[{ required: true, whitespace: true, max: 32 }]} />
        </ModalForm>
    );
    return (
        <PageContainer title="Nhóm khách hàng" subTitle="Khuyến mãi và giá theo số lượng có thể dành riêng cho một nhóm">
            <ProTable<Group> rowKey="id" search={false} options={false} pagination={false} loading={!groups} dataSource={groups} scroll={{ x: 'max-content' }} toolBarRender={() => [form()]}
                columns={[
                    { title: 'Nhóm', render: (_, g) => (g.id === 0 ? 'Khách chưa đăng nhập' : g.code) },
                    { title: 'Số khách', align: 'right', render: (_, g) => (g.id === 0 ? '—' : may(ACL.customers) ? <Link to={`/customers/all?group=${g.id}`}>{g.customers}</Link> : g.customers) },
                    {
                        title: '', render: (_, g) => (g.id === 0 ? null : (
                            <Space>
                                {form(g)}
                                {g.id > 1 && <Popconfirm title={`Xóa nhóm ${g.code}?`} description={`${g.customers} khách sẽ chuyển sang nhóm ${groups?.find((o) => o.id === 1)?.code ?? 'mặc định'}; giá riêng của nhóm bị xóa.`}
                                    onConfirm={() => run(del(`rest/customerGroups/${g.id}`))}><a>Xóa</a></Popconfirm>}
                            </Space>
                        )),
                    },
                ]} />
        </PageContainer>
    );
}
