import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormDigit, ProFormSelect, ProFormText, ProTable } from '@ant-design/pro-components';
import { Alert, App, Button, Popconfirm, Space } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, current, del, get, may, message as text, money, put } from '../api';
import { inVietnamese } from '../operations';
import { exported } from './system/Exchange';

interface Rate { id: number; country_id: string; postcode: string; min_subtotal: number; price: number }
interface All { rates: Rate[]; offered: boolean }

export default function TableRates() {
    const { message } = App.useApp();
    const [all, setAll] = useState<All>();
    const [countries, setCountries] = useState<{ id: string; full_name_english: string }[]>([]);
    const reload = () => get<All>('v1/admin/table-rates').then(setAll, (e) => message.error(text(e)));
    useEffect(() => {
        void reload();
        get<typeof countries>('rest/directory/countries').then(setCountries, () => undefined);
    }, []);
    const country = (id: string) => (id === '*' ? 'Mọi nước' : `${countries.find((c) => c.id === id)?.full_name_english ?? id} (${id})`);
    const run = async (act: Promise<unknown>) => {
        try {
            await act;
            await reload();
            return true;
        } catch (e) {
            message.error(inVietnamese(text(e)));
            return false;
        }
    };
    const form = (r?: Rate) => (
        <ModalForm<Omit<Rate, 'id'>> key="form" title={r ? 'Sửa mức phí' : 'Thêm mức phí'} width={440} modalProps={{ destroyOnHidden: true }}
            initialValues={r ? { ...r, postcode: r.postcode === '*' ? '' : r.postcode } : { min_subtotal: 0 }} trigger={r ? <a>Sửa</a> : <Button type="primary">Thêm mức phí</Button>}
            onFinish={(v) => run(put('v1/admin/table-rates', { id: r?.id, country_id: v.country_id, postcode: v.postcode || '*', min_subtotal: v.min_subtotal ?? 0, price: v.price }))}>
            <ProFormSelect name="country_id" label="Nước" showSearch allowClear={false} rules={[{ required: true }]} options={[{ value: '*', label: 'Mọi nước' }, ...countries.map((c) => ({ value: c.id, label: country(c.id) }))]} />
            <ProFormText name="postcode" label="Mã bưu chính" placeholder="Tất cả" extra="Một mã: 70000. Các mã bắt đầu bằng: 70*." />
            <ProFormDigit name="min_subtotal" label={`Tiền hàng từ (${current().base_currency})`} min={0} extra="Tính sau giảm giá." />
            <ProFormDigit name="price" label={`Phí giao cả đơn (${current().base_currency})`} min={0} rules={[{ required: true }]} />
        </ModalForm>
    );
    return (
        <PageContainer title="Bảng phí vận chuyển" subTitle="Nơi nhỏ nhất chứa địa chỉ giao được chọn trước, rồi đến mức tiền hàng cao nhất đã đạt">
            {all && !all.offered && (
                <Alert type="warning" showIcon style={{ marginBottom: 16 }} title="Khách chưa chọn được cách giao này."
                    description={<>Bật <strong>Theo bảng phí</strong> trong {may(ACL.config) ? <Link to="/stores/settings">Cấu hình, phần Vận chuyển</Link> : 'Cấu hình, phần Vận chuyển'}.</>} />
            )}
            <ProTable<Rate> rowKey="id" search={false} options={false} pagination={{ defaultPageSize: 50, hideOnSinglePage: true }} loading={!all} dataSource={all?.rates} scroll={{ x: 'max-content' }}
                toolBarRender={() => [
                    ...(may(ACL.import) ? [<Link key="in" to="/system/data/import"><Button>Nhập từ CSV</Button></Link>] : []),
                    ...(may(ACL.export) ? [<Button key="out" href={exported('table_rates')}>Xuất CSV</Button>] : []),
                    form(),
                ]}
                columns={[
                    { title: 'Nước', render: (_, r) => country(r.country_id) },
                    { title: 'Mã bưu chính', render: (_, r) => (r.postcode === '*' ? 'Tất cả' : r.postcode) },
                    { title: 'Tiền hàng từ', align: 'right', render: (_, r) => money(r.min_subtotal) },
                    { title: 'Phí giao', align: 'right', render: (_, r) => (r.price === 0 ? 'Miễn phí' : money(r.price)) },
                    { title: '', render: (_, r) => <Space>{form(r)}<Popconfirm title="Xóa mức phí này?" onConfirm={() => run(del(`v1/admin/table-rates/${r.id}`))}><a>Xóa</a></Popconfirm></Space> },
                ]} />
        </PageContainer>
    );
}
