import { useEffect, useState } from 'react';
import { ModalForm, PageContainer, ProFormDigit, ProFormSelect, ProTable } from '@ant-design/pro-components';
import { App, Button, Popconfirm, Space } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, del, get, may, message as text, put } from '../../api';
import { exported } from './Exchange';

interface Rate { country: string; rate: number }
interface Country { id: string; full_name_english: string }

export default function TaxRates() {
    const { message } = App.useApp();
    const [rates, setRates] = useState<Rate[]>();
    const [countries, setCountries] = useState<Country[]>([]);
    const reload = () => get<Rate[]>('v1/admin/system/tax-rates').then(setRates, (e) => message.error(text(e)));
    useEffect(() => {
        void reload();
        get<Country[]>('rest/directory/countries').then(setCountries, () => undefined);
    }, []);
    const name = (id: string) => `${countries.find((c) => c.id === id)?.full_name_english ?? id} (${id})`;
    const form = (rate?: Rate) => (
        <ModalForm<Rate> key="form" title={rate ? `Thuế suất ${name(rate.country)}` : 'Thêm thuế suất'} width={400} modalProps={{ destroyOnHidden: true }} initialValues={rate}
            trigger={rate ? <a>Sửa</a> : <Button type="primary">Thêm thuế suất</Button>}
            onFinish={async (v) => {
                try {
                    await put('v1/admin/system/tax-rates', { ...rate, ...v });
                    await reload();
                    return true;
                } catch (e) {
                    message.error(text(e));
                    return false;
                }
            }}>
            {!rate && <ProFormSelect name="country" label="Nước" showSearch rules={[{ required: true }]} options={countries.filter((c) => !rates?.some((r) => r.country === c.id)).map((c) => ({ value: c.id, label: name(c.id) }))} />}
            <ProFormDigit name="rate" label="Thuế suất (%)" min={0} max={100} fieldProps={{ precision: 2 }} rules={[{ required: true }]} />
        </ModalForm>
    );
    return (
        <PageContainer title="Nhập và xuất thuế suất">
            <ProTable<Rate> rowKey="country" search={false} options={false} pagination={false} loading={!rates} dataSource={rates}
                headerTitle="Tính theo nước giao hàng" toolBarRender={() => [
                    ...(may(ACL.import) ? [<Link key="in" to="/system/data/import"><Button>Nhập từ CSV</Button></Link>] : []),
                    ...(may(ACL.export) ? [<Button key="out" href={exported('tax_rates')}>Xuất CSV</Button>] : []),
                    form(),
                ]}
                columns={[
                    { title: 'Nước', render: (_, r) => name(r.country) },
                    { title: 'Thuế suất', align: 'right', render: (_, r) => `${r.rate.toLocaleString('vi-VN')}%` },
                    {
                        title: '', render: (_, r) => (
                            <Space>
                                {form(r)}
                                <Popconfirm title={`Xóa thuế suất ${name(r.country)}?`} onConfirm={() => del(`v1/admin/system/tax-rates/${r.country}`).then(reload, (e) => message.error(text(e)))}><a>Xóa</a></Popconfirm>
                            </Space>
                        ),
                    },
                ]} />
        </PageContainer>
    );
}
